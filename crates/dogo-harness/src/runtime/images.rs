//! 图片仅由用户上传。存储按会话隔离；提供商、插件和工具参数都不能指定本地文件路径。
use super::{ImageTool, turn::TurnContext};
use super::{RunError, RunResult, RunService};
use crate::{
    llm::{ModelClient, ModelRequest},
    model::ModelRef,
    store::SqliteStore,
    tools::ToolSnapshot,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use dogo_ai::Message;
use image::{ImageFormat, ImageReader};
use ring::digest::{SHA256, digest};
use serde_json::Value;

pub(super) const MAX_IMAGES: usize = 4;
pub(super) const MAX_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn decode(encoded: Vec<String>) -> RunResult<Vec<(String, Vec<u8>)>> {
    if encoded.len() > MAX_IMAGES {
        return Err(RunError::invalid("每次最多发送 4 张图片"));
    }
    let mut left = MAX_BYTES;
    let mut images = Vec::new();
    for data in encoded {
        let invalid = || RunError::invalid("图片损坏或格式不支持，请使用 PNG 或 JPEG");
        if data.len() > left.div_ceil(3) * 4 {
            return Err(RunError::invalid("图片总大小不能超过 8 MiB"));
        }
        let bytes = STANDARD.decode(data).map_err(|_| invalid())?;
        left = left
            .checked_sub(bytes.len())
            .ok_or_else(|| RunError::invalid("图片总大小不能超过 8 MiB"))?;
        let format = image::guess_format(&bytes).map_err(|_| invalid())?;
        if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
            return Err(invalid());
        }
        let reader = || ImageReader::with_format(std::io::Cursor::new(&bytes), format);
        let (w, h) = reader().into_dimensions().map_err(|_| invalid())?;
        if w.max(h) > 8192 || w.saturating_mul(h) > 20_000_000 {
            return Err(RunError::invalid(
                "请缩小图片，最长边 8192 像素，最多 2000 万像素",
            ));
        }
        let mut checked = reader();
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(128 * 1024 * 1024);
        checked.limits(limits);
        checked.decode().map_err(|_| invalid())?;
        let id = URL_SAFE_NO_PAD.encode(digest(&SHA256, &bytes).as_ref());
        images.push((id, bytes));
    }
    Ok(images)
}

/// 模型菜单、任务准入和推理采用同一条能力选择规则。原生输入不依赖插件。
#[derive(Clone, Copy)]
pub(super) enum ImageMode {
    Native,
    Local(&'static ImageTool),
    Unavailable,
}

impl ImageMode {
    pub(super) fn for_step(
        client: &ModelClient,
        context: &TurnContext<'_>,
        history: &[Message],
    ) -> Self {
        if context.conversation_id.is_none()
            || !history
                .iter()
                .any(|m| m["role"] == "user" && m["dogo_images"].is_array())
        {
            return Self::Unavailable;
        }
        Self::resolve(client, context.model, context.tools.capabilities.image_tool)
    }

    pub(super) fn tool(self) -> Option<&'static ImageTool> {
        match self {
            Self::Local(tool) => Some(tool),
            _ => None,
        }
    }

    /// 以最后实际发给模型的工具表和消息为准。工作流可以收窄工具，窗口也可能已裁掉所有图片。
    pub(super) fn apply(
        self,
        store: &SqliteStore,
        chat: i64,
        messages: &mut [Message],
        definitions: &mut Vec<Value>,
        snapshot: &mut ToolSnapshot,
        request: &mut ModelRequest<'_>,
    ) -> dogo_ai::Result<()> {
        if !messages.iter().any(|m| m["dogo_images"].is_array()) {
            if let Some(tool) = self.tool() {
                definitions.retain(|d| d["name"] != tool.name);
                snapshot.restrict_to(definitions);
            }
            return Ok(());
        }
        let mode = match self {
            Self::Local(tool) if !definitions.iter().any(|d| d["name"] == tool.name) => {
                Self::Unavailable
            }
            Self::Native => {
                request.pin_model();
                Self::Native
            }
            _ => self,
        };
        prepare(store, chat, messages, mode, snapshot)
    }

    fn resolve(client: &ModelClient, model: &str, tool: Option<&'static ImageTool>) -> Self {
        if client.supports_images(model) {
            return Self::Native;
        }
        if ModelRef::parse(model).supports_tools()
            && let Some(tool) = tool
        {
            return Self::Local(tool);
        }
        Self::Unavailable
    }
}

impl RunService {
    pub fn image_mode(&self, model: &str) -> Option<&'static str> {
        match ImageMode::resolve(&self.model, model, self.tools.capabilities.image_tool) {
            ImageMode::Native => Some("native"),
            ImageMode::Local(tool) => Some(tool.name),
            ImageMode::Unavailable => None,
        }
    }

    pub fn image(&self, chat: i64, id: &str) -> RunResult<String> {
        Ok(STANDARD.encode(self.store.image(chat, id)?))
    }
}

/// 模型只看临时编号；允许调用的集合由已裁剪的消息生成，不能跨会话猜测摘要。
fn prepare(
    store: &SqliteStore,
    chat: i64,
    messages: &mut [Message],
    mode: ImageMode,
    snapshot: &mut ToolSnapshot,
) -> dogo_ai::Result<()> {
    let mut allowed = std::collections::BTreeMap::new();
    let mut remaining = MAX_BYTES;
    let mut slots = MAX_IMAGES;
    let mut number: usize = messages
        .iter()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["dogo_images"].as_array())
        .map(Vec::len)
        .sum();
    for item in messages.iter_mut().rev() {
        let Some(ids) = item.as_object_mut().and_then(|m| m.remove("dogo_images")) else {
            continue;
        };
        if item["role"] != "user" {
            continue;
        }
        let Some(ids) = ids.as_array() else { continue };
        number -= ids.len();
        let mut text = item["content"].as_str().unwrap_or_default().to_owned();
        let mut urls = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let id = id.as_str().ok_or("图片引用无效")?;
            let n = number + index + 1;
            if matches!(mode, ImageMode::Native) && slots > 0 {
                let bytes = store.image(chat, id)?;
                if bytes.len() <= remaining {
                    remaining -= bytes.len();
                    slots -= 1;
                    let mime = image::guess_format(&bytes)?.to_mime_type();
                    urls.push(format!("data:{mime};base64,{}", STANDARD.encode(bytes)));
                    continue;
                }
                slots = 0;
            }
            if let ImageMode::Local(tool) = mode {
                text.push_str(&format!(
                    "\n[图片 {n}，未提供像素，需要读取时调用 {}(image={n})]",
                    tool.name
                ));
                allowed.insert(n, id.to_owned());
            } else if matches!(mode, ImageMode::Native) {
                text.push_str("\n[较早的图片未载入，如需查看请用户重新附上]");
            } else {
                text.push_str("\n[图片附件，当前模型无法查看]");
            }
        }
        item["content"] = dogo_ai::user_content(&text, urls);
    }
    if !allowed.is_empty() {
        snapshot.images = Some((chat, allowed));
    }
    Ok(())
}
