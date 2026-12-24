// A small Markdown reader for project notes: headings, paragraphs, lists (nested), checklists,
// tables, code blocks, quotes, rules, and inline bold / italic / code / strike / links / images.
// It builds a tree that Markdown.tsx turns into React elements, so HTML in a note is shown as
// text and never run. Pure (no React) so tests can run it under plain Node.

export type Inline =
  | { t: "text"; v: string }
  | { t: "code"; v: string }
  | { t: "strong" | "em" | "del"; c: Inline[] }
  | { t: "link"; href: string; c: Inline[] }
  | { t: "img"; src: string; alt: string }
  | { t: "br" };
export type ListItem = { c: Inline[]; check: boolean | null; /** index among the note's checkboxes */ box: number; sub: Block[] };
export type Block =
  | { t: "h"; level: number; c: Inline[]; id: string }
  | { t: "p"; c: Inline[] }
  | { t: "code"; lang: string; v: string }
  | { t: "quote"; c: Block[] }
  | { t: "hr" }
  | { t: "list"; ordered: boolean; start: number; items: ListItem[] }
  | { t: "table"; align: ("left" | "right" | "center" | null)[]; head: Inline[][]; rows: Inline[][][] };

/** Text longer than this in one piece shows as it is written, and so does a whole note longer than
 *  MAX_NOTE: hunting for marks in it could hold up the screen, Stop button and all. */
const MAX_PIECE = 10_000;
const MAX_NOTE = 400_000;
/** The one long line that means something: a picture written into the note itself. */
const DATA_PIC = /^\s*!\[([^\]]*)\]\((data:image\/(?:png|jpe?g|gif|webp);base64,[A-Za-z0-9+/=]+)\)\s*$/;
/** Quotes and lists inside each other, at most this deep. */
const MAX_DEPTH = 20;

// ---------------------------------------------------------------- inline

export function inline(s: string): Inline[] {
  if (s.length > MAX_PIECE) return [{ t: "text", v: s }];
  const out: Inline[] = [];
  let text = "";
  const flush = () => {
    if (text) out.push({ t: "text", v: text });
    text = "";
  };
  let i = 0;
  while (i < s.length) {
    const ch = s[i];
    const rest = s.slice(i);
    let m: RegExpExecArray | null;
    if (ch === "\\" && i + 1 < s.length && /[\\`*_{}[\]()#+\-.!|~<>]/.test(s[i + 1])) {
      text += s[i + 1];
      i += 2;
      continue;
    }
    if (ch === "`" && (m = /^(`+)([\s\S]*?[^`])\1(?!`)/.exec(rest))) {
      flush();
      out.push({ t: "code", v: m[2].trim() || m[2] });
      i += m[0].length;
      continue;
    }
    if (ch === "!" && (m = /^!\[([^\]]*)\]\(\s*<?([^)\s>]+)>?(?:\s+"[^"]*")?\s*\)/.exec(rest))) {
      flush();
      out.push({ t: "img", alt: m[1], src: m[2] });
      i += m[0].length;
      continue;
    }
    if (ch === "[" && (m = /^\[((?:[^\][]|\[[^\]]*\])*)\]\(\s*<?([^)\s>]+)>?(?:\s+"[^"]*")?\s*\)/.exec(rest))) {
      flush();
      out.push({ t: "link", href: m[2], c: inline(m[1]) });
      i += m[0].length;
      continue;
    }
    if (ch === "<" && (m = /^<((?:https?:\/\/|mailto:)[^>\s]+)>/.exec(rest))) {
      flush();
      out.push({ t: "link", href: m[1], c: [{ t: "text", v: m[1] }] });
      i += m[0].length;
      continue;
    }
    if ((ch === "*" || ch === "_") && (m = (ch === "*" ? /^\*\*(?=\S)([\s\S]*?\S)\*\*/ : /^__(?=\S)([\s\S]*?\S)__(?!\w)/).exec(rest))) {
      flush();
      out.push({ t: "strong", c: inline(m[1]) });
      i += m[0].length;
      continue;
    }
    if (ch === "~" && (m = /^~~(?=\S)([\s\S]*?\S)~~/.exec(rest))) {
      flush();
      out.push({ t: "del", c: inline(m[1]) });
      i += m[0].length;
      continue;
    }
    // _x_ only at word edges, so snake_case_names stay as they are.
    if ((ch === "*" || ch === "_") && (ch === "*" || !/\w/.test(s[i - 1] ?? "")) && (m = (ch === "*" ? /^\*(?=[^\s*])([\s\S]*?[^\s*])\*(?!\*)/ : /^_(?=\S)([\s\S]*?\S)_(?!\w)/).exec(rest))) {
      flush();
      out.push({ t: "em", c: inline(m[1]) });
      i += m[0].length;
      continue;
    }
    if (ch === "\n") {
      // Two spaces or a backslash before a line end is a hard break; otherwise a space.
      if (/ {2,}$/.test(text) || text.endsWith("\\")) {
        text = text.replace(/(\\| {2,})$/, "");
        flush();
        out.push({ t: "br" });
      } else text = text.replace(/ +$/, "") + " ";
      i++;
      continue;
    }
    if ((m = /^https?:\/\/[^\s<>()]+[^\s<>().,;:!?'"]/.exec(rest)) && !/\w/.test(s[i - 1] ?? "")) {
      flush();
      out.push({ t: "link", href: m[0], c: [{ t: "text", v: m[0] }] });
      i += m[0].length;
      continue;
    }
    text += ch;
    i++;
  }
  flush();
  return out;
}

/** Plain text of some inlines (for heading ids and alt text). */
export const plain = (c: Inline[]): string =>
  c.map((x) => (x.t === "text" || x.t === "code" ? x.v : x.t === "img" ? x.alt : x.t === "br" ? " " : "c" in x ? plain(x.c) : "")).join("");
export const slug = (s: string) => s.toLowerCase().trim().replace(/[^\w\s-]/g, "").replace(/\s+/g, "-");

// ---------------------------------------------------------------- blocks

const RULE = /^ {0,3}([-*_])(?:\s*\1){2,}\s*$/;
const HEAD = /^ {0,3}(#{1,6})(?:\s+(.*?))?\s*#*\s*$/;
const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([^`\s]*)/;
const ITEM = /^( *)([-*+]|\d{1,9}[.)])(\s+|$)(.*)$/;
const QUOTE = /^ {0,3}> ?(.*)$/;
const ROW = /^\s*\|?.*\|.*$/;
const SEP = /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/;

const cells = (row: string) => {
  let r = row.trim();
  if (r.startsWith("|")) r = r.slice(1);
  if (r.endsWith("|") && !r.endsWith("\\|")) r = r.slice(0, -1);
  const out: string[] = [];
  let cur = "";
  for (let i = 0; i < r.length; i++) {
    if (r[i] === "\\" && r[i + 1] === "|") {
      cur += "|";
      i++;
    } else if (r[i] === "|") {
      out.push(cur.trim());
      cur = "";
    } else cur += r[i];
  }
  out.push(cur.trim());
  return out;
};

export function parse(md: string): Block[] {
  const lines = md.replace(/\r\n?/g, "\n").replace(/\t/g, "    ").split("\n");
  const size = lines.reduce((n, l) => n + (l.length > MAX_PIECE ? 0 : l.length), 0);
  if (size > MAX_NOTE) return [{ t: "code", lang: "", v: md }];
  return blocks(lines, { box: 0, ids: new Map(), depth: 0 });
}

type Counter = { box: number; ids: Map<string, number>; depth: number };

function blocks(lines: string[], k: Counter): Block[] {
  if (k.depth >= MAX_DEPTH) return [{ t: "code", lang: "", v: lines.join("\n") }];
  k.depth++;
  try {
    const out: Block[] = [];
    let from = 0;
    lines.forEach((l, i) => {
      if (l.length <= MAX_PIECE) return;
      const pic = DATA_PIC.exec(l);
      out.push(...readBlocks(lines.slice(from, i), k), pic ? { t: "p", c: [{ t: "img", alt: pic[1], src: pic[2] }] } : { t: "code", lang: "", v: l });
      from = i + 1;
    });
    out.push(...readBlocks(from ? lines.slice(from) : lines, k));
    return out;
  } finally {
    k.depth--;
  }
}

function readBlocks(lines: string[], k: Counter): Block[] {
  const out: Block[] = [];
  let i = 0;
  const startsBlock = (l: string) => HEAD.test(l) || FENCE.test(l) || QUOTE.test(l) || RULE.test(l) || ITEM.test(l);
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) {
      i++;
      continue;
    }
    let m: RegExpExecArray | null;
    if ((m = FENCE.exec(line))) {
      const fence = m[1];
      const ind = line.length - line.trimStart().length;
      const body: string[] = [];
      i++;
      while (i < lines.length && !new RegExp(`^ {0,3}${fence[0] === "`" ? "`" : "~"}{${fence.length},}\\s*$`).test(lines[i])) body.push(lines[i++].replace(new RegExp(`^ {0,${ind}}`), ""));
      i++;
      out.push({ t: "code", lang: m[2] ?? "", v: body.join("\n") });
      continue;
    }
    if (RULE.test(line) && !(ITEM.test(line) && /^ *[-*] +[^-*\s]/.test(line))) {
      out.push({ t: "hr" });
      i++;
      continue;
    }
    if ((m = HEAD.exec(line))) {
      const c = inline(m[2] ?? "");
      let id = slug(plain(c)) || "section";
      const n = k.ids.get(id) ?? 0;
      k.ids.set(id, n + 1);
      if (n) id = `${id}-${n}`;
      out.push({ t: "h", level: m[1].length, c, id });
      i++;
      continue;
    }
    if (QUOTE.test(line)) {
      const body: string[] = [];
      while (i < lines.length && lines[i].trim()) {
        const q = QUOTE.exec(lines[i]);
        if (q) body.push(q[1]);
        else if (!startsBlock(lines[i])) body.push(lines[i].trim());
        else break;
        i++;
      }
      out.push({ t: "quote", c: blocks(body, k) });
      continue;
    }
    if (ROW.test(line) && i + 1 < lines.length && SEP.test(lines[i + 1]) && line.includes("|")) {
      const head = cells(line);
      const align = cells(lines[i + 1]).map((c) => (/^:-+:$/.test(c) ? "center" : /-+:$/.test(c) ? "right" : /^:-+/.test(c) ? "left" : null));
      i += 2;
      const rows: Inline[][][] = [];
      while (i < lines.length && lines[i].trim() && lines[i].includes("|")) {
        const r = cells(lines[i++]);
        rows.push(head.map((_, c) => inline(r[c] ?? "")));
      }
      out.push({ t: "table", align: head.map((_, c) => align[c] ?? null), head: head.map(inline), rows });
      continue;
    }
    if ((m = ITEM.exec(line))) {
      const [list, next] = parseList(lines, i, k);
      out.push(list);
      i = next;
      continue;
    }
    // Paragraph: runs until a blank line or the start of another block.
    const body: string[] = [line.trim()];
    i++;
    while (i < lines.length && lines[i].trim() && !startsBlock(lines[i]) && !(lines[i].includes("|") && i + 1 < lines.length && SEP.test(lines[i + 1]))) body.push(lines[i++].trim());
    out.push({ t: "p", c: inline(body.join("\n")) });
  }
  return out;
}

function parseList(lines: string[], start: number, k: Counter): [Block, number] {
  const first = ITEM.exec(lines[start])!;
  const indent = first[1].length;
  const ordered = /\d/.test(first[2]);
  const items: ListItem[] = [];
  let i = start;
  while (i < lines.length) {
    const m = ITEM.exec(lines[i]);
    if (!m || m[1].length !== indent || /\d/.test(m[2]) !== ordered) break;
    const contentCol = m[1].length + m[2].length + Math.min(Math.max(m[3].length, 1), 4);
    let text = m[4];
    let check: boolean | null = null;
    const cb = /^\[([ xX])\]\s+/.exec(text);
    if (cb) {
      check = cb[1] !== " ";
      text = text.slice(cb[0].length);
    }
    const box = check === null ? -1 : k.box++;
    const own: string[] = [text];
    const sub: string[] = [];
    i++;
    let blank = false;
    while (i < lines.length) {
      const l = lines[i];
      if (!l.trim()) {
        blank = true;
        i++;
        continue;
      }
      const lead = l.length - l.trimStart().length;
      const im = ITEM.exec(l);
      if (lead <= indent && (im || blank)) break;
      if (lead < indent + 2 && !im && blank) break;
      if (im && lead > indent) {
        sub.push(l.slice(Math.min(lead, contentCol)));
        i++;
        // Everything indented under this sub-item belongs to it.
        while (i < lines.length && (!lines[i].trim() || lines[i].length - lines[i].trimStart().length > indent)) {
          if (!lines[i].trim() && (i + 1 >= lines.length || lines[i + 1].length - lines[i + 1].trimStart().length <= indent)) break;
          sub.push(lines[i].slice(Math.min(lines[i].length - lines[i].trimStart().length, contentCol)));
          i++;
        }
        continue;
      }
      if (lead <= indent && (HEAD.test(l) || FENCE.test(l) || RULE.test(l) || QUOTE.test(l))) break;
      if (sub.length) sub.push(l.slice(Math.min(lead, contentCol)));
      else own.push(l.trim());
      blank = false;
      i++;
    }
    items.push({ c: inline(own.join("\n")), check, box, sub: sub.length ? blocks(sub, k) : [] });
  }
  return [{ t: "list", ordered, start: ordered ? parseInt(first[2], 10) : 1, items }, i];
}
