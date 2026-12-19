/** Web 端编译期插件清单。业务功能仍由服务端能力查询决定是否展示。 */
export const COMPILED_PLUGINS = Object.freeze(["usage", "scheduler"]);

export function assemblePlugins(requested = []) {
  const compiled = new Set(COMPILED_PLUGINS);
  if (compiled.size !== COMPILED_PLUGINS.length) {
    throw new Error("插件标识重复");
  }
  const enabled = [];
  for (const id of requested) {
    if (!id) continue;
    // 服务端可能启用仅含后台实现的插件；本端未编译时跳过界面装配。
    if (!compiled.has(id)) continue;
    if (enabled.includes(id)) throw new Error("插件标识重复：" + id);
    enabled.push(id);
  }
  return enabled;
}
