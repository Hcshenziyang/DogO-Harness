//! 图片仅由用户上传。存储按会话隔离；提供商、插件和工具参数都不能指定本地文件路径。
use super::{ImageTool, turn::TurnContext};
use super::{RunError, RunResult, RunService};
use crate::{
    llm::ModelClient,
    model::ModelRef,
    store::{ImageAttachment, SqliteStore},
    tools::ToolSnapshot,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use dogo_ai::Message;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use ring::digest::{SHA256, digest};
use serde_json::Value;

pub(super) const MAX_IMAGES: usize = 4;
pub(super) const MAX_BYTES: usize = 8 * 1024 * 1024;

/// 从已经过会话历史授权过滤的记录中，补足当前任务未使用的原图名额。
pub(super) fn historical_images(previous: &[Message], current: &[Message]) -> Vec<Value> {
    let count = current
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["dogo_images"].as_array())
        .map(Vec::len)
        .sum();
    let mut prior: Vec<_> = previous
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["dogo_images"].as_array())
        .flatten()
        .rev()
        .take(MAX_IMAGES.saturating_sub(count))
        .cloned()
        .collect();
    prior.reverse();
    prior
}

pub(super) fn decode(encoded: Vec<String>) -> RunResult<Vec<ImageAttachment>> {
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
        let mut decoder = checked.into_decoder().map_err(|_| invalid())?;
        let orientation = decoder
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let decoded = DynamicImage::from_decoder(decoder).map_err(|_| invalid())?;
        // 复用上传校验已解码的像素，只缩小大图。预览失败不得阻止原图入队。
        let preview = if bytes.len() > 128 * 1024 {
            let mut thumb = decoded.thumbnail(200, 200);
            thumb.apply_orientation(orientation);
            let mut output = std::io::Cursor::new(Vec::new());
            thumb
                .write_to(&mut output, ImageFormat::Png)
                .ok()
                .map(|()| output.into_inner())
                .filter(|data| data.len() < bytes.len())
        } else {
            None
        };
        let digest = URL_SAFE_NO_PAD.encode(digest(&SHA256, &bytes).as_ref());
        images.push(ImageAttachment {
            digest,
            body: bytes,
            preview,
        });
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
        Self::for_messages(
            client,
            context.execution_model(),
            context.tools.capabilities.image_tool,
            history,
        )
    }

    pub(super) fn for_messages(
        client: &ModelClient,
        model: &str,
        tool: Option<&'static ImageTool>,
        messages: &[Message],
    ) -> Self {
        if !messages
            .iter()
            .any(|m| m["role"] == "user" && m["dogo_images"].is_array())
        {
            return Self::Unavailable;
        }
        Self::resolve(client, model, tool)
    }

    pub(super) fn tool(self) -> Option<&'static ImageTool> {
        match self {
            Self::Local(tool) => Some(tool),
            _ => None,
        }
    }

    /// 以最后实际发给模型的工具表和消息为准。调度器可以收窄工具，窗口也可能已裁掉所有图片。
    pub(super) fn apply(
        self,
        store: &SqliteStore,
        chat: i64,
        messages: &mut [Message],
        definitions: &mut Vec<Value>,
        snapshot: &mut ToolSnapshot,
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

    pub fn image_chunk(
        &self,
        chat: i64,
        id: &str,
        preview: bool,
        offset: usize,
    ) -> RunResult<(String, usize)> {
        let (bytes, total) = self.store.image_chunk(chat, id, preview, offset)?;
        if total > MAX_BYTES {
            return Err(RunError::invalid("图片过大，无法载入"));
        }
        Ok((STANDARD.encode(bytes), total))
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
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_and_chunks_are_scoped_and_never_replace_original_bytes() {
        let mut seed = 1_u32;
        let pixels = image::RgbImage::from_fn(640, 512, |_, _| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let [_, r, g, b] = seed.to_le_bytes();
            image::Rgb([r, g, b])
        });
        let mut cursor = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut cursor, ImageFormat::Png).unwrap();
        let bytes = cursor.into_inner();
        let images = decode(vec![STANDARD.encode(&bytes)]).unwrap();
        let id = &images[0].digest;
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "fixture").unwrap();
        let chat = store.create(1, None).unwrap();
        let other = store.create(1, None).unwrap();
        store
            .create_run_with_images(
                chat.id,
                1,
                None,
                "image",
                &serde_json::json!({}),
                &images,
                None,
            )
            .unwrap();
        let (thumb, size) = store.image_chunk(chat.id, id, true, 0).unwrap();
        assert_eq!(thumb.len(), size);
        assert!(size < bytes.len());
        let preview = image::load_from_memory(&thumb).unwrap();
        assert_eq!((preview.width(), preview.height()), (200, 160));
        let (mut first, total) = store.image_chunk(chat.id, id, false, 0).unwrap();
        assert!(first.len() < total);
        let (second, _) = store.image_chunk(chat.id, id, false, first.len()).unwrap();
        first.extend(second);
        assert_eq!(first, bytes);
        assert_eq!(store.image(chat.id, id).unwrap(), bytes);
        assert!(store.image_chunk(chat.id, id, false, total).is_err());
        assert!(store.image_chunk(other.id, id, true, 0).is_err());
        let branch = store
            .fork_transcript(
                &chat,
                1,
                &[serde_json::json!({
                    "role":"user","content":"分支","agent_id":1,"images":[id]
                })],
                Some(0),
                None,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(store.image_chunk(branch.id, id, true, 0).unwrap().0, thumb);
        store.delete(chat.id).unwrap();
        assert!(store.image_chunk(chat.id, id, false, 0).is_err());
        assert_eq!(store.image(branch.id, id).unwrap(), bytes);
    }
}
