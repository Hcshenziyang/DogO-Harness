// 只提交用户查看过的文件版本及所选变更段。写回前由宿主复核版本和磁盘内容。
export function reviewFile(panel, file, {
  path, api, send, render, isCurrent, button, row, element, text, tag,
}) {
  panel.append(button("查看变更段", async () => {
    const diff = await api(path + "?id=" + file.id);
    if (!isCurrent()) return;
    const keep = new Set(diff.keep);
    panel.replaceChildren(element("strong", null, diff.path));
    for (const h of diff.hunks) {
      const label = "采用 · 第 " + h.old_line + " 行";
      const check = text(label, "", "checkbox");
      check.checked = keep.has(h.id);
      check.onchange = () => check.checked ? keep.add(h.id) : keep.delete(h.id);
      row(panel, tag(label, check));
      panel.append(element("pre", "removed", h.before), element("pre", "added", h.after));
    }
    const apply = async values => {
      if (!isCurrent() || !confirm("将所选内容写回 " + diff.path + "？命令和外部服务的副作用无法撤销。")) return;
      await send(path, {files: [{id: diff.id, revision: diff.revision, keep: values}]});
      if (isCurrent()) await render();
    };
    const actions = row(panel);
    if (diff.keep.length) actions.append(button("撤销此文件", () => apply([])));
    actions.append(button("应用选择", () => apply([...keep])));
  }));
}
