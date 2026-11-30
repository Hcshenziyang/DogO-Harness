/** 读取静态站点自己的配置，所有业务请求都发往同一个 HTTP API。 */
const configUrl = new URL("./config.json", import.meta.url);
const baseUrl = fetch(configUrl).then(async response => {
  if (!response.ok) throw new Error("无法读取前端 config.json");
  const { apiBaseUrl } = await response.json();
  if (typeof apiBaseUrl !== "string" || !apiBaseUrl.trim()) throw new Error("请在 config.json 配置 apiBaseUrl");
  return new URL(apiBaseUrl, configUrl).href.replace(/\/+$/, "");
});

export async function api(path, { method = "GET", body } = {}) {
  const options = { method };
  if (body !== undefined) {
    options.headers = { "Content-Type": "application/json" };
    options.body = JSON.stringify(body);
  }
  const base = await baseUrl;
  let response;
  try {
    response = await fetch(base + path, options);
  } catch {
    throw new Error("无法连接 API（" + base + "），请检查后端地址和允许的网页来源。");
  }
  if (!response.ok) {
    const data = await response.json().catch(() => null);
    const error = new Error(data?.error || "请求失败（" + response.status + "）");
    error.status = response.status;
    throw error;
  }
  if (response.status === 202 || response.status === 204) return;
  return response.json();
}
