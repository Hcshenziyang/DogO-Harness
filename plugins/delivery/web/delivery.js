// 协作编辑器存在时，贡献交付验证配置。缺少组件时不覆盖旧设置。
export function mount(byId) {
  const fields = byId("agent-fields");
  fields.insertAdjacentHTML("afterend", '<label>验证命令 <input id="agent-verification" maxlength="4096"></label>');
  fields.parentElement.insertAdjacentHTML("beforeend", '<small>独立审查需将 read_only 和 temporary.independent_review 设为 true，并依赖带交付检查的步骤。审查助手看不到上游结论，读完全部待审文件后才能提交裁决。</small>');
}

export function load(prefs, byId) {
  const field = byId("agent-verification");
  if (field) field.value = prefs.verification ?? "";
}

export function save(prefs, byId) {
  const field = byId("agent-verification");
  if (field) prefs.verification = field.value;
}

// 只在用户选择检查规则后提交当前回复，报告与原消息分开显示。
export function replyCheck(actions, text, { element, api }) {
  const open = element("button", "btn-bubble-action", "检查回复");
  open.type = "button";
  actions.append(open);
  open.onclick = () => {
    const dialog = element("dialog", "settings-dialog");
    const form = element("form", "settings-form");
    const kind = element("select");
    kind.setAttribute("aria-label", "检查规则");
    kind.append(new Option("非空文本", "non_empty"), new Option("Markdown 标题", "markdown_heading"),
      new Option("JSON 对象", "json_object"));
    const report = element("p", "edit-hint");
    report.setAttribute("role", "status");
    const submit = element("button", "btn btn-primary", "运行检查");
    const close = element("button", "btn", "关闭");
    close.type = "button";
    close.onclick = () => dialog.close();
    dialog.onclose = () => dialog.remove();
    kind.onchange = () => { report.textContent = ""; };
    form.onsubmit = async event => {
      event.preventDefault();
      submit.disabled = kind.disabled = true;
      try {
        const check = {path: "reply.md", validators: [{kind: kind.value}]};
        const result = await api("/delivery/check", {method: "POST", body: {text, check}});
        report.textContent = (result.passed ? "通过 · " : "未通过 · ") + result.report;
      } catch (error) {
        report.textContent = error.message;
      } finally {
        submit.disabled = kind.disabled = false;
      }
    };
    form.append(element("h2", null, "检查回复"), kind, report, submit, close);
    dialog.append(form);
    document.body.append(dialog);
    dialog.showModal();
  };
}
