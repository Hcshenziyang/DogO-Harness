//! HTTP 兼容协议。调用方组装带认证、代理和连接超时策略的请求，协议层只处理消息和流。
mod exchange;
pub(crate) mod sse;
use crate::{Completion, Model, ModelInput, Result};
pub use exchange::{Exchange, ModelTimeout};
use reqwest::RequestBuilder;

pub use crate::responses::{ResponsesRequest, stream as responses_stream};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Responses,
    ChatCompletions,
    Omlx,
}

impl Protocol {
    /// 上游名称可能不同于调用方的完整模型引用，历史中的推理内容按原引用隔离。
    pub async fn send(
        self,
        request: RequestBuilder,
        upstream: &str,
        input: &ModelInput<'_>,
    ) -> Result<Completion> {
        self.send_traced(request, upstream, input, &mut Exchange::default())
            .await
    }

    /// 将一次推理的诊断交给宿主，重试时使用新的 Exchange。
    pub async fn send_traced(
        self,
        request: RequestBuilder,
        upstream: &str,
        input: &ModelInput<'_>,
        trace: &mut Exchange,
    ) -> Result<Completion> {
        let mut reply = match self {
            Self::Responses => crate::responses::infer(request, upstream, input, trace).await?,
            Self::ChatCompletions | Self::Omlx => {
                crate::chat::infer(request, upstream, self == Self::Omlx, input, trace).await?
            }
        };
        reply.model = input.model.to_owned();
        Ok(reply)
    }
}

/// 直接接入单一端点。通过闭包复用 Client，每一步只新建请求，不缓存凭据。
pub struct HttpModel<F> {
    pub protocol: Protocol,
    pub request: F,
}

impl<F> Model for HttpModel<F>
where
    F: Fn() -> RequestBuilder + Sync,
{
    async fn complete(&self, input: ModelInput<'_>) -> Result<Completion> {
        self.protocol
            .send((self.request)(), input.model, &input)
            .await
    }
}
