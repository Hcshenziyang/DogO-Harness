/** 读取静态站点自己的配置，所有业务请求都发往同一个 HTTP API。 */
const configUrl = new URL("./config.json", import.meta.url);
const baseUrl = fetch(configUrl).then(async response => {
  if (!response.ok) throw new Error("无法读取前端 config.json");
  const { apiBaseUrl } = await response.json();
  if (typeof apiBaseUrl !== "string" || !apiBaseUrl.trim()) throw new Error("请在 config.json 配置 apiBaseUrl");
  return new URL(apiBaseUrl, configUrl).href.replace(/\/+$/, "");
});

export async function api(path, { method = "GET", body } = {}) {
  const options = { method, headers: {} };
  if (body !== undefined) {
    options.headers = { "Content-Type": "application/json" };
    options.body = JSON.stringify(body);
  }
  const base = await baseUrl;
  let response;
  try {
    response = await request(base, path, options);
  } catch {
    throw new Error("无法连接 API（" + base + "），请检查后端地址和允许的网页来源。");
  }
  if (!response.ok) {
    const data = await response.json().catch(() => null);
    const error = new Error(data?.error || "请求失败（" + response.status + "）");
    error.status = response.status;
    throw error;
  }
  if (response.status === 204 || !response.headers.get("content-type")?.includes("json")) return;
  return response.json();
}

let secret = "", unlocking;
function unlock() {
  if (unlocking) return unlocking;
  const dialog = document.getElementById("admin-login");
  const input = dialog.querySelector("input");
  input.value = "";
  dialog.showModal();
  unlocking = new Promise(resolve => {
    dialog.onclose = () => {
      secret = dialog.returnValue === "ok" ? input.value : "";
      input.value = "";
      unlocking = null;
      resolve(secret);
    };
  });
  return unlocking;
}

async function request(base, path, options) {
  const local = ["127.0.0.1", "localhost"].includes(new URL(base).hostname);
  const fetchOnce = () => {
    if (secret && local) options.headers.Authorization = "Bearer " + secret;
    return fetch(base + path, { ...options, redirect:"error" });
  };
  const result = await fetchOnce();
  if (result.status === 401 && local && !options.signal?.aborted) {
    if (options.headers.Authorization || !secret) await unlock();
    if (secret) return fetchOnce();
  }
  return result;
}

// Authenticated SSE. Each reconnect starts with a full progress snapshot.
export async function watchEvents(path, signal, receive) {
  const base = await baseUrl;
  let delay = 500;
  while (!signal.aborted) {
    try {
      const response = await request(base, path, { headers: { Accept:"text/event-stream" }, signal });
      if ([401,403,404].includes(response.status)) return;
      if (!response.ok || !response.body) throw new Error();
      let buffer = "";
      const decoder = new TextDecoder();
      const reader = response.body.getReader();
      while (!signal.aborted) {
        const { value, done } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, {stream:true});
        const lines = buffer.split("\n");
        buffer = lines.pop();
        for (const line of lines) {
          if (line.startsWith("data:")) {
            receive(JSON.parse(line.slice(5)));
            delay = 500;
          }
        }
      }
    } catch { /* retry below, normal history requests remain available */ }
    if (signal.aborted) break;
    await new Promise(resolve => setTimeout(resolve, delay));
    delay = Math.min(10000, delay * 2);
  }
}
