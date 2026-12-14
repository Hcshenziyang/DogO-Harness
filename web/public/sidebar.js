import { byId } from "./ui.js";

/** 绑定侧栏的按钮、键盘和屏幕宽度变化，返回切换会话时用的关闭操作。 */
export function setupSidebar() {
  const sidebar = byId("sidebar");
  const toggle = byId("sidebar-toggle");
  const mobile = matchMedia("(max-width: 768px)");

  function setSidebar(open) {
    const wasOpen = sidebar.classList.contains("open");
    open = open && mobile.matches;
    sidebar.classList.toggle("open", open);
    sidebar.inert = mobile.matches && !open;
    document.querySelector("main").inert = open;
    byId("sidebar-overlay").hidden = !open;
    toggle.setAttribute("aria-expanded", String(mobile.matches ? open : !sidebar.classList.contains("collapsed")));
    if (open) {
      sidebar.setAttribute("role", "dialog");
      sidebar.setAttribute("aria-modal", "true");
      byId("close-sidebar").focus();
    } else {
      sidebar.removeAttribute("role");
      sidebar.removeAttribute("aria-modal");
      if (wasOpen) (mobile.matches ? toggle : byId("brand-home")).focus();
    }
  }

  const closeSidebar = () => setSidebar(false);
  toggle.addEventListener("click", () => {
    if (!mobile.matches) sidebar.classList.toggle("collapsed");
    setSidebar(true);
  });
  byId("close-sidebar").addEventListener("click", closeSidebar);
  byId("sidebar-overlay").addEventListener("click", closeSidebar);
  mobile.addEventListener("change", closeSidebar);
  closeSidebar();

  sidebar.addEventListener("keydown", event => {
    if (!sidebar.classList.contains("open")) return;
    if (event.key === "Escape") {
      event.preventDefault();
      closeSidebar();
    } else if (event.key === "Tab") {
      const buttons = [...sidebar.querySelectorAll("button:enabled, select:enabled, input:enabled, summary")].filter(btn => btn.getClientRects().length);
      const first = buttons[0];
      const last = buttons.at(-1);
      if (event.shiftKey && document.activeElement === first || !event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        (event.shiftKey ? last : first).focus();
      }
    }
  });

  return closeSidebar;
}
