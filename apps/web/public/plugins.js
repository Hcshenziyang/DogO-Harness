// 只加载服务端已挂载且本地包含的界面。动态导入失败时仍保留基础模型和会话页面。
const interfaces = [
  "delivery", "collaboration", "experience", "change_review", "memory",
  "terminal", "monitor", "usage", "scheduler",
];

// 源码默认只提供核心界面，打包时写入实际发布的组件清单。
const packaged = [];

export async function assemblePlugins(features, mounted) {
  const modules = new Map();
  const visible = new Set(features.filter(id => interfaces.includes(id)));
  await Promise.all(interfaces.map(async id => {
    if (!visible.has(id)) return;
    if (mounted.has(id) && packaged.includes(id)) {
      try {
        modules.set(id, await import("./plugins/" + id + ".js"));
        return;
      } catch (error) {
        console.warn("插件界面不可用", id, error);
      }
    }
    visible.delete(id);
  }));
  return { visible, modules };
}
