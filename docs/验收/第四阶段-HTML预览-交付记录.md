# 第四阶段 4.1：HTML 预览 交付记录

- 记录时间：2026-12-19
- 范围：将桌面 HTML 预览从宿主源码迁到 `plugins/html_preview/desktop/`。Web 无预览实现，服务端无新路由。
- 宿主通过 `DesktopPreview` 贡献入口。Markdown 和原文复制仍由宿主渲染。
- 预览限制保持不变：无文件 URL、取消外部导航、默认禁止脚本、关闭窗口时停止加载。

## 三种状态

| 状态 | 本轮结果 |
| --- | --- |
| 已构建并启用 | 插件源码参与编译，入口仍受 `html_preview` 开关控制 |
| 已构建但关闭 | 开关关闭时不显示预览按钮，原文复制仍在 |
| 未参与构建 | 仅编译 `apps/desktop/*.swift` 可通过，缺少插件源码仍可构建 |

## 本轮验证

- `swiftc -D DOGO_PLUGIN_HTML_PREVIEW -typecheck apps/desktop/*.swift plugins/html_preview/desktop/*.swift` 通过
- `swiftc -typecheck apps/desktop/*.swift` 通过

未做完整 GUI 点验。

## 回退

把 `plugins/html_preview/desktop/HTMLPreview.swift` 移回 `apps/desktop/`，恢复宿主直接引用 `OpenHTML` / `HTMLButton`。
