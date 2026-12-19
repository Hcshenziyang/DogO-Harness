export async function loadUsage(api) {
  return api("/usage");
}

export function renderMonthly(root, usage, usageError, card, row) {
  const monthly = card(root, "本月用量 · UTC");
  if (usageError) row(monthly, "用量读取失败：" + usageError);
  else {
    if (!usage.length) row(monthly, "本月暂无模型请求");
    for (const meter of usage) {
      row(monthly, meter.model + " · " + meter.requests + " 次调用 · " + (meter.estimated ? "约 " : "") + meter.tokens.toLocaleString() + " tokens" + (meter.usd == null ? "" : " · ≈ $" + meter.usd.toFixed(5)));
    }
  }
}

export function priceValue(visible, field, fallback) {
  return visible ? +field.value : (fallback ?? 0);
}
