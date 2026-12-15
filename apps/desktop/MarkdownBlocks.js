// This script only receives strings as arguments. Markdown content is never evaluated.
const reader = markdownit({html: false, breaks: true}).disable("image");
reader.validateLink = url => /^(https?:\/\/|mailto:)/i.test(url);
function richText(token) {
  const out = [], style = {};
  for (const part of token.children) {
    switch (part.type) {
    case "strong_open": style.bold = true; break;
    case "strong_close": delete style.bold; break;
    case "em_open": style.em = true; break;
    case "em_close": delete style.em; break;
    case "s_open": style.strike = true; break;
    case "s_close": delete style.strike; break;
    case "link_open": style.link = part.attrGet("href"); break;
    case "link_close": delete style.link; break;
    case "code_inline": out.push({...style, code:true, text:part.content}); break;
    case "hardbreak": case "softbreak": out.push({text:"\n"}); break;
    default: if (part.content) out.push({...style, text:part.content});
    }
  }
  return out;
}
const partials = new Map();
function dogoBlocks(source, stream) {
  const cached = partials.get(stream);
  const reuse = cached && source.startsWith(cached.prefix);
  const prefix = reuse ? cached.prefix : "";
  const blocks = reuse ? cached.blocks.slice() : [];
  const tail = source.slice(prefix.length);
  const lists = [];
  let quote = 0, marker, heading, table, row, align;
  let boundary = 0, count = blocks.length;
  function emit(content) {
    blocks.push({indent:lists.length, quote, marker, ...content});
    marker = undefined;
  }
  for (const t of reader.parse(tail, {})) {
    if (!t.level && t.map) {
      boundary = t.map[0];
      count = blocks.length;
    }
    switch(t.type) {
    case "blockquote_open": quote++; break;
    case "blockquote_close": quote--; break;
    case "ordered_list_open": lists.push(Number(t.attrGet("start") ?? 1)); break;
    case "bullet_list_open": lists.push(null); break;
    case "ordered_list_close": case "bullet_list_close": lists.pop(); break;
    case "list_item_open":
      marker = lists.at(-1) == null ? "•" : lists[lists.length - 1]++ + ".";
      break;
    case "list_item_close": marker = undefined; break;
    case "heading_open": heading = Number(t.tag.slice(1)); break;
    case "heading_close": heading = undefined; break;
    case "hr": emit({kind:"rule"}); break;
    case "code_block": case "fence":
      emit({kind:"code", language:t.info.trim().split(/\s+/)[0], text:t.content});
      break;
    case "table_open": table = []; break;
    case "table_close": emit({kind:"table", rows:table}); table = null; break;
    case "tr_open": row = []; table.push(row); break;
    case "th_open": case "td_open": align = (t.attrGet("style") || "").split(":")[1]; break;
    case "inline": {
      const spans = richText(t);
      if (table) { row.push({spans, align}); break; }
      const check = marker && !spans[0]?.code && spans[0]?.text.match(/^\[([ xX])\]\s+/);
      if (check) {
        marker = check[1] === " " ? "☐" : "☑";
        spans[0].text = spans[0].text.slice(check[0].length);
      }
      emit({kind:"text", spans, heading});
      break;
    }
    }
  }
  // Keep only complete top-level blocks. The final render always resolves all references again.
  if (stream) {
    if (partials.size >= 8) partials.delete(partials.keys().next().value);
    const complete = tail.split("\n", boundary).join("\n");
    partials.set(stream, {prefix:prefix + (boundary ? complete + "\n" : ""), blocks:blocks.slice(0,count)});
  }
  return JSON.stringify(blocks);
}
function forgetStream(id) { partials.delete(id); }
