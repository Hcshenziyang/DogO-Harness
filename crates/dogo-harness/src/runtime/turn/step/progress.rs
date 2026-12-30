//! 只在工具批次结束时统计真实进展，不把执行正文、参数或指纹传给调度者。
use crate::tools::ToolResult;
use dogo_agent::{ToolCall, ToolOutput, ToolStatus};
use serde_json::Value;
use std::collections::VecDeque;

#[derive(Default)]
pub(in crate::runtime::turn) struct StepProgress {
    recent: VecDeque<[u8; 32]>,
    stagnant: usize,
    cause: Option<&'static str>,
}

impl StepProgress {
    pub(super) fn repeated(&self) -> usize {
        if self.cause == Some("failures") {
            0
        } else {
            self.stagnant
        }
    }

    /// 这是最后一道防空转保护。在线调度可以多次纠偏，单纯的“继续”不能重置计数。
    /// 执行者拿到任何新回执就解除停滞，不对正常推进的任务设置总批次上限。
    pub(in crate::runtime::turn) fn guard(&self, supervised: bool) -> Option<&'static str> {
        if self.stagnant >= if supervised { 12 } else { 6 } {
            self.cause
        } else {
            None
        }
    }

    pub(in crate::runtime::turn) fn observe(&mut self, calls: &[ToolCall], results: &[ToolResult]) {
        self.batch(
            calls
                .iter()
                .zip(results)
                .map(|(call, result)| (call, &result.output, result.effect.is_read())),
        );
    }

    pub(super) fn recall(&mut self, call: &ToolCall, result: &ToolOutput) {
        self.batch([(call, result, true)]);
    }

    fn batch<'a>(
        &mut self,
        results: impl IntoIterator<Item = (&'a ToolCall, &'a ToolOutput, bool)>,
    ) {
        let mut fresh = false;
        let mut completed = false;
        let mut only_reads = true;
        for (call, result, read) in results {
            if result.status != ToolStatus::Completed {
                continue;
            }
            completed = true;
            only_reads &= read;
            let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
            hash.update(call.name.as_bytes());
            hash.update(&[0]);
            let args = serde_json::from_str::<Value>(&call.arguments).unwrap_or_default();
            if read && let Some(path) = args["path"].as_str() {
                // 同一文件换范围读取相同内容不算新进展。
                hash.update(path.as_bytes());
            } else {
                hash.update(args.to_string().as_bytes());
            }
            hash.update(&[0]);
            hash.update(result.output.as_bytes());
            let key = hash.finish().as_ref().try_into().unwrap();
            if !self.recent.contains(&key) {
                fresh = true;
                if self.recent.len() == 256 {
                    self.recent.pop_front();
                }
                self.recent.push_back(key);
            }
        }
        if fresh {
            self.stagnant = 0;
            self.cause = None;
            return;
        }
        self.stagnant += 1;
        self.cause = Some(if !completed {
            "failures"
        } else if only_reads {
            "repeated_reads"
        } else {
            "stalled"
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Effect;
    use serde_json::json;

    fn batch(p: &mut StepProgress, files: &[(&str, Option<&str>)]) {
        let calls: Vec<_> = files
            .iter()
            .map(|(path, _)| ToolCall {
                call_id: "id".into(),
                name: "read_file".into(),
                arguments: json!({"path":path}).to_string(),
                status: None,
            })
            .collect();
        let results: Vec<_> = calls
            .iter()
            .zip(files)
            .map(|(call, (_, body))| ToolResult {
                effect: Effect::ReadFile,
                output: match body {
                    Some(text) => ToolOutput::completed(call, *text),
                    None => ToolOutput::not_executed(call, "missing"),
                },
            })
            .collect();
        p.observe(&calls, &results);
    }

    #[test]
    fn identical_recall_history_cannot_run_forever() {
        let mut p = StepProgress::default();
        let call = ToolCall {
            call_id: "a".into(),
            name: "recall_history".into(),
            arguments: json!({"record":1,"offset":0}).to_string(),
            status: None,
        };
        for _ in 0..13 {
            p.recall(&call, &ToolOutput::completed(&call, "same message"));
        }
        assert_eq!(p.guard(true), Some("repeated_reads"));
    }

    #[test]
    fn guard_only_counts_batches_without_progress() {
        let mut p = StepProgress::default();
        for i in 0..14 {
            let file = if i % 2 == 0 { "a" } else { "b" };
            batch(&mut p, &[(file, Some("same")), ("c", Some("same"))]);
            assert_eq!(p.guard(false).is_some(), i >= 7);
            assert_eq!(p.guard(true).is_some(), i == 13);
        }
        assert_eq!(p.guard(true), Some("repeated_reads"));
        for i in 0..100 {
            batch(&mut p, &[("a", Some("same")), ("b", Some(&i.to_string()))]);
            assert_eq!(p.repeated(), 0);
            assert!(p.guard(false).is_none());
        }
        for i in 1..=12 {
            batch(&mut p, &[("missing", None), ("other", None)]);
            assert_eq!(p.guard(true).is_some(), i == 12);
        }
        assert_eq!(p.guard(true), Some("failures"));
    }
}
