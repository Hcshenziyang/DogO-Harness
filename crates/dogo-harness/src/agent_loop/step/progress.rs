//! 停滞只由调用的真实结果驱动。文件、记忆与 MCP 正文均是不透明的数据。
use crate::tools;
use serde_json::json;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Progress {
    Advanced,
    Read,
    Failed,
    Rework,
}
#[derive(Default)]
pub(super) struct StepProgress {
    pub(super) evidence_errors: u8,
    pub(super) plan_retry: Option<String>,
    pub(super) summary_retry: bool,
    previous: Option<serde_json::Value>,
    count: u8,
    replan: Option<String>,
    stagnant: u8,
    observed: bool,
    last_read: Option<serde_json::Value>,
}
impl StepProgress {
    pub(super) fn begin_step(&mut self) -> Option<String> {
        self.observed = false;
        self.replan.take()
    }

    pub(super) fn observe(
        &mut self,
        call: &tools::ToolRequest<'_>,
        result: &str,
        progress: Progress,
    ) -> Result<(), dogo_ai::Error> {
        if progress == Progress::Advanced {
            *self = Self::default();
            return Ok(());
        }
        let args = serde_json::from_str::<serde_json::Value>(call.arguments)
            .unwrap_or_else(|_| json!(call.arguments));
        if self.observed {
            return Ok(());
        }
        self.observed = true;
        let key = json!([call.name, args]);
        // 逐段改写可能需要多轮，只限制相同参数的无效返工。
        if progress == Progress::Rework && self.previous.as_ref() != Some(&key) {
            self.stagnant = 0;
            self.replan = None;
        }
        if progress == Progress::Read {
            let signature = json!([
                key,
                format!(
                    "{:?}",
                    ring::digest::digest(&ring::digest::SHA256, result.as_bytes())
                )
            ]);
            if self.last_read.as_ref() != Some(&signature) {
                *self = Self {
                    observed: true,
                    last_read: Some(signature),
                    ..Default::default()
                };
                return Ok(());
            }
            self.stagnant += 1;
            if self.stagnant == 2 {
                self.replan = Some(format!("{} 连续返回相同信息", call.name))
            }
            if self.stagnant >= 4 {
                return Err("重新规划后仍重复读取同一结果，已停止".into());
            }
            return Ok(());
        }
        self.stagnant += 1;
        if self.stagnant >= 7 {
            return Err("重新规划后仍连续失败，已停止".into());
        }
        if self.previous.as_ref() == Some(&key) {
            self.count += 1
        } else {
            self.previous = Some(key);
            self.count = 1
        }
        if self.count == 2 || self.stagnant == 4 {
            self.replan = Some(format!("{} 多次失败", call.name))
        }
        if self.count >= 3 {
            return Err(format!(
                "工具 {} 以相同参数连续失败 3 次，已停止。请检查执行记录后调整任务或授权。",
                call.name
            )
            .into());
        }
        Ok(())
    }
}
