import { assemblePlugins } from "./plugins.js";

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
let visibleFeatures = new Set(DEFAULT_VISIBLE_FEATURES);
let modules = new Map();
let generation = 0;

export function pluginModule(id) {
  return modules.get(id);
}

export function hasFeature(id) {
  return visibleFeatures.has(id);
}

export function visibleFeatureIds() {
  return FEATURE_IDS.filter(hasFeature);
}

/** 用服务端返回的功能标识替换当前可见集合。查询失败时传入空值。 */
export async function applyServerFeatures(payload) {
  const current = ++generation;
  const ids = fixture ?? (Array.isArray(payload?.features) ? payload.features : []);
  const mounted = fixture ?? (Array.isArray(payload?.plugins) ? payload.plugins : []);
  const result = await assemblePlugins(ids.filter(id => FEATURE_IDS.includes(id)), new Set(mounted));
  if (current !== generation) return false;
  visibleFeatures = result.visible;
  modules = result.modules;
  return true;
}

/** 项目优先级不是稳定功能标识，界面默认隐藏。 */
export const projectPriorityVisible = globalThis.__DOGO_PROJECT_PRIORITY__ === true;
