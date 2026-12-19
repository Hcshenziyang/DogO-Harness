// 现有浏览器回归显式注入完整可见列表；默认最小界面不启用这些入口。
const FEATURE_IDS = [
  "html_preview", "usage", "monitor", "scheduler", "terminal",
  "memory", "change_review", "experience", "collaboration", "delivery",
];

const script = ({ ids, projectPriority }) => {
  window.__DOGO_CLIENT_FEATURES__ = ids;
  window.__DOGO_PROJECT_PRIORITY__ = projectPriority;
};

async function useFullFeatures(page, { projectPriority = true } = {}) {
  await page.addInitScript(script, { ids: FEATURE_IDS, projectPriority });
}

async function useFullFeaturesForContext(context, { projectPriority = true } = {}) {
  await context.addInitScript(script, { ids: FEATURE_IDS, projectPriority });
}

module.exports = { FEATURE_IDS, useFullFeatures, useFullFeaturesForContext };
