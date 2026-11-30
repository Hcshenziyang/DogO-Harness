import { api } from "./api.js";
import { byId } from "./ui.js";

export function showProjects(projects, selectedId) {
  const picker = byId("project-select");
  picker.replaceChildren(new Option("无项目", ""), ...projects.map(project => {
    const option = new Option(project.name, String(project.id));
    option.title = project.workspace_root ?? "";
    return option;
  }));
  picker.value = selectedId == null ? "" : String(selectedId);
  picker.title = picker.selectedOptions[0]?.title ?? "";
}

export function setupProjectEditor(onCreated) {
  const dialog = byId("project-dialog");
  const form = byId("project-form");
  const error = byId("project-error");
  const save = byId("save-project");
  let edit;
  byId("new-project").addEventListener("click", () => {
    edit = {};
    form.reset();
    error.hidden = true;
    save.disabled = false;
    dialog.showModal();
  });
  byId("close-project").addEventListener("click", () => dialog.close());
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (save.disabled) return;
    const current = edit;
    save.disabled = true;
    error.hidden = true;
    const body = {
      name: form.elements.namedItem("name").value.trim(),
      workspace_root: form.elements.namedItem("workspace_root").value.trim() || null,
    };
    try {
      const project = await api("/projects", { method: "POST", body });
      const active = dialog.open && current === edit;
      if (active) dialog.close();
      onCreated(project, active);
    } catch (err) {
      if (dialog.open && current === edit) {
        error.textContent = err.message;
        error.hidden = false;
        save.disabled = false;
      }
    }
  });
}
