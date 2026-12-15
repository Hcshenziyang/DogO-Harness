import { api } from "./api.js";
import { byId } from "./ui.js";

/** 新接手的助手成为本会话后续回合的默认接收者。 */
export function setupHandoff(currentView, currentAgents, onSaved) {
  const dialog = byId("handoff-dialog");
  const picker = byId("handoff-agent");
  const save = byId("save-handoff");
  const error = byId("handoff-error");
  let target;
  byId("handoff-chat").addEventListener("click", () => {
    const view = currentView();
    if (!view.id || !view.ready) return;
    byId("conversation-menu").open = false;
    target = { id: view.id, defaultAgentId: view.defaultAgentId };
    picker.replaceChildren(...currentAgents().map(agent => new Option(agent.name, String(agent.id))));
    picker.value = String(target.defaultAgentId);
    picker.disabled = false;
    save.disabled = true;
    error.hidden = true;
    dialog.showModal();
  });
  picker.addEventListener("change", () => { save.disabled = Number(picker.value) === target.defaultAgentId; });
  byId("close-handoff").addEventListener("click", () => dialog.close());
  byId("handoff-form").addEventListener("submit", async event => {
    event.preventDefault();
    if (save.disabled) return;
    const edit = target;
    save.disabled = picker.disabled = true;
    error.hidden = true;
    try {
      const info = await api("/conversations/" + edit.id, {
        method: "PATCH", body: { default_agent_id: Number(picker.value) },
      });
      if (dialog.open && edit === target) dialog.close();
      onSaved(info);
    } catch (err) {
      if (dialog.open && edit === target) {
        error.textContent = err.message;
        error.hidden = false;
        save.disabled = picker.disabled = false;
      }
    }
  });
}
