//! 为每次模型请求组装和裁剪上下文，不修改持久化的原始历史。
mod recall;
mod window;

pub(crate) use recall::visible_record;
pub(crate) use window::window;
