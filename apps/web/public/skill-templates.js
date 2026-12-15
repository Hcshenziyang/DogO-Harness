// 只从与页面一起发布的模板目录取 Markdown。模板选择不会安装技能或授予工具权限。
const directory = new URL("./templates/", import.meta.url);
const validId = id => typeof id === "string" && /^[A-Za-z0-9_-]{1,64}$/.test(id);

export async function skillTemplates() {
  const response = await fetch(new URL("catalog.json", directory));
  if (!response.ok) throw new Error("无法读取技能模板清单");
  const { initial, entries } = await response.json();
  const ids = new Set();
  if (!Array.isArray(entries)) throw new Error("技能模板清单格式无效");
  for (const entry of entries) {
    if (!validId(entry?.id) || ids.has(entry.id) ||
        typeof entry.title !== "string" || !entry.title.trim() ||
        (entry.suggestName != null && typeof entry.suggestName !== "boolean")) {
      throw new Error("技能模板清单包含无效或重复的条目");
    }
    ids.add(entry.id);
  }
  if (!ids.has(initial)) throw new Error("技能模板清单缺少默认项");
  return entries;
}

export async function templateBody({ id }) {
  if (!validId(id)) throw new Error("技能模板路径无效");
  const response = await fetch(new URL(id + "/SKILL.md", directory));
  if (!response.ok) throw new Error("无法读取技能模板");
  const data = await response.arrayBuffer();
  if (data.byteLength > 65536) throw new Error("技能模板超过 64 KiB");
  const body = new TextDecoder("utf-8", { fatal: true }).decode(data);
  if (!body.trim()) throw new Error("技能模板为空");
  return body;
}
