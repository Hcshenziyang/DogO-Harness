export function renderEditor(panel, options) {
  const { message, start, interval, watch, flow, row, tag, button, element, onAdd } = options;
  panel.append(message);
  row(panel, start, tag("间隔分钟", interval), ...(flow ? [tag("协作", flow)] : []));
  row(panel, watch, button("添加计划", onAdd));
  panel.append(element("small", null, "重复间隔填 0 表示单次，指定现有文件则在内容变化时触发。"));
}

export async function removeJob(remove, id) {
  await remove("/tasks/" + id);
}
