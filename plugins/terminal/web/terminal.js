// 只管理面板的读取周期。切页或关闭时停止刷新，进程仍由宿主管理。
export async function renderTerminal(root, {
  path, projectId, agentId, space, text, element, row, button, card, api, send, render, isCurrent, issue,
}) {
  const command = text("启动命令");
  if (!projectId) root.append(element("p", null, "终端将在默认工作目录启动。"));
  row(root, command, button("启动终端", async () => {
    await send(path, {
      workspace_id: projectId ? space() : undefined,
      agent_id: agentId,
      command: command.value,
    });
    if (isCurrent()) await render();
  }));

  const { sessions } = await api(path);
  if (!isCurrent()) return;
  for (const session of sessions) {
    const panel = card(root, session.command + " · " + session.root);
    const url = path + "/" + session.id;
    const output = element("pre"), entry = text("发送一行");
    panel.append(output);
    row(panel, entry,
      button("输入", async () => {
        await send(url, { action: "input", input: entry.value + "\n" });
        entry.value = "";
      }),
      button("停止", () => send(url, { action: "stop" })),
      button("移除", async () => {
        await send(url, { action: "forget" });
        if (isCurrent()) await render();
      }),
    );
    async function read() {
      if (!isCurrent()) return;
      try {
        const result = await send(url, { action: "read" });
        if (!isCurrent()) return;
        output.textContent = result.output || result.status;
        if (result.status === "running" || result.status === "stopping") setTimeout(read, 700);
      } catch (error) {
        if (isCurrent()) issue.textContent = error.message;
      }
    }
    read();
  }
}
