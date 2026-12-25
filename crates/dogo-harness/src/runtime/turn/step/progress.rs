//! 停滞只由调用的真实结果驱动。文件、记忆与 MCP 正文均是不透明的数据。
use dogo_agent::ToolCall;
use serde_json::json;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Advanced,
    Read,
    Failed,
    Rework,
}
#[derive(Default)]
pub struct StepProgress {
    previous: Option<serde_json::Value>,
    count: u8,
    replan: Option<String>,
    stagnant: u8,
    observed: bool,
    // 每轮保留有限个内容指纹。换文件、换范围不能让已重复的整批读取重新算作进展。
    recent: std::collections::VecDeque<[u8; 32]>,
    batch: Vec<[u8; 32]>,
    repeated: usize,
    familiar: usize,
    read_rounds: usize,
}
impl StepProgress {
    pub(super) fn replanning(&self) -> bool {
        self.replan.is_some()
    }
    pub(super) fn begin_step(&mut self) -> Option<String> {
        self.observed = false;
        self.replan.take()
    }

    /// 工具批次及其回执已写入断点，再决定是否需要暂停。混合批次中的新结果也参与判断。
    pub(super) fn stalled(&mut self) -> bool {
        if self.batch.is_empty() {
            return false;
        }
        let n = self.batch.len();
        let known = self
            .batch
            .iter()
            .filter(|key| self.recent.contains(key))
            .count();
        for key in self.batch.drain(..) {
            if self.recent.len() == 256 {
                self.recent.pop_front();
            }
            self.recent.push_back(key);
        }
        self.read_rounds += 1;
        self.repeated = if known == n { self.repeated + 1 } else { 0 };
        self.familiar = if known * 4 >= n * 3 {
            self.familiar + 1
        } else {
            0
        };
        if self.repeated == 3 || self.familiar == 6 || self.read_rounds == 24 {
            self.replan = Some(format!(
                "连续 {} 批只读，最近一批 {known}/{n} 条是重复结果。停止循环扫描，直接实施或说明阻塞",
                self.read_rounds
            ));
        }
        self.repeated >= 6 || self.familiar >= 12 || self.read_rounds >= 48
    }

    pub(super) fn restored(read_count: usize) -> Self {
        let mut state = Self::default();
        if read_count >= 48 {
            state.replan = Some(format!(
                "从已读取 {read_count} 次的断点恢复，请沿用已有结论，禁止重新大范围扫描"
            ));
        }
        state
    }

    pub fn observe(
        &mut self,
        call: &ToolCall,
        result: &str,
        progress: Progress,
    ) -> Result<(), dogo_ai::Error> {
        if progress == Progress::Advanced {
            *self = Self::default();
            return Ok(());
        }
        if progress == Progress::Read {
            let args: serde_json::Value = serde_json::from_str(&call.arguments).unwrap_or_default();
            let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
            hash.update(call.name.as_bytes());
            hash.update(&[0]);
            if let Some(path) = args["path"].as_str() {
                hash.update(path.as_bytes());
            } else {
                hash.update(args.to_string().as_bytes());
            }
            hash.update(&[0]);
            hash.update(result.as_bytes());
            self.batch.push(hash.finish().as_ref().try_into().unwrap());
            return Ok(());
        }
        let args = serde_json::from_str::<serde_json::Value>(&call.arguments)
            .unwrap_or_else(|_| json!(call.arguments));
        if self.observed {
            return Ok(());
        }
        self.observed = true;
        let key = json!([call.name, args]);
        if progress == Progress::Rework && self.previous.as_ref() != Some(&key) {
            self.stagnant = 0;
            self.replan = None;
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

#[cfg(test)]
mod tests {
    use super::*;
    fn read(p: &mut StepProgress, file: &str, body: &str) {
        let call = ToolCall {
            call_id: "a".into(),
            name: "read_file".into(),
            arguments: json!({"path":file}).to_string(),
            status: None,
        };
        p.observe(&call, body, Progress::Read).unwrap();
    }
    #[test]
    fn alternating_batches_replan_then_pause_and_fresh_content_is_progress() {
        let mut p = StepProgress::default();
        for i in 0..8 {
            let file = if i % 2 == 0 { "a" } else { "b" };
            read(&mut p, file, "same");
            read(&mut p, "c", "same");
            assert_eq!(p.stalled(), i == 7);
            if i == 4 {
                assert!(p.begin_step().is_some());
            }
        }
        for i in 0..10 {
            read(&mut p, "a", "same");
            read(&mut p, "b", &i.to_string());
            assert!(!p.stalled());
        }
        assert!(StepProgress::restored(2000).replanning());
    }
}
