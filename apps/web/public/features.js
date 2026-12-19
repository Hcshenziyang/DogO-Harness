/** 两端共用的稳定功能标识。可见集合取本地可展示项与服务端允许项的交集。 */
export const FEATURE_IDS = Object.freeze([
  "html_preview",
  "usage",
  "monitor",
  "scheduler",
  "terminal",
  "memory",
  "change_review",
  "experience",
  "collaboration",
  "delivery",
]);

/** 查询失败或尚未取到服务端能力时，只保留核心界面。 */
export const DEFAULT_VISIBLE_FEATURES = Object.freeze([]);

// 自动化测试夹具可在页面脚本执行前显式注入完整可见列表，以保留旧界面回归。
const injected = globalThis.__DOGO_CLIENT_FEATURES__;
const fixture = Array.isArray(injected)
  ? injected.filter(id => FEATURE_IDS.includes(id))
  : null;
export const visibleFeatures = new Set(fixture ?? DEFAULT_VISIBLE_FEATURES);

export function hasFeature(id) {
  return visibleFeatures.has(id);
}

export function visibleFeatureIds() {
  return FEATURE_IDS.filter(hasFeature);
}

/** 用服务端返回的功能标识替换当前可见集合。查询失败时传入空值。 */
export function applyServerFeatures(payload) {
  if (fixture) return visibleFeatureIds();
  visibleFeatures.clear();
  const ids = Array.isArray(payload?.features) ? payload.features : [];
  for (const id of ids) {
    if (FEATURE_IDS.includes(id)) visibleFeatures.add(id);
  }
  return visibleFeatureIds();
}

/** 项目优先级不是稳定功能标识，界面默认隐藏。 */
export const projectPriorityVisible = globalThis.__DOGO_PROJECT_PRIORITY__ === true;
