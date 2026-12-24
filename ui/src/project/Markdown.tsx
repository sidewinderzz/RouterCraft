// Shows a project note. Images and links that point at files in the project open from the zip;
// checklist boxes can be ticked (the ticks are kept per note). HTML in a note shows as text.
import { Fragment, useMemo, type ReactNode } from "react";
import { openLink } from "../api/backend";
import { parse, plain, type Block, type Inline } from "./mdparse";

export type MdLinks = {
  /** A blob URL for an image path written in the note, or null when it isn't in the project. */
  image: (src: string) => string | null;
  /** Follows a link to a file in the project. */
  follow: (href: string) => void;
};

export function Markdown(p: { text: string; links: MdLinks; ticks: Record<number, boolean>; onTick: (box: number, on: boolean) => void }) {
  const tree = useMemo(() => parse(p.text), [p.text]);
  const ctx = { ...p };
  return <div className="md">{tree.map((b, i) => block(b, i, ctx))}</div>;
}

type Ctx = Parameters<typeof Markdown>[0];

function inl(c: Inline[], x: Ctx): ReactNode {
  return c.map((n, i) => {
    switch (n.t) {
      case "text":
        return <Fragment key={i}>{n.v}</Fragment>;
      case "code":
        return <code key={i}>{n.v}</code>;
      case "strong":
        return <strong key={i}>{inl(n.c, x)}</strong>;
      case "em":
        return <em key={i}>{inl(n.c, x)}</em>;
      case "del":
        return <del key={i}>{inl(n.c, x)}</del>;
      case "br":
        return <br key={i} />;
      case "img": {
        const src = /^data:image\/(png|jpe?g|gif|webp);/i.test(n.src) ? n.src : x.links.image(n.src);
        return src ? <img key={i} src={src} alt={n.alt} title={n.alt || undefined} /> : <span key={i} className="md-missing" title={`${n.src} isn't in the project`}>[{n.alt || n.src}]</span>;
      }
      case "link": {
        const web = /^(https?:|mailto:)/i.test(n.href);
        return (
          <a
            key={i}
            href={web ? n.href : "#"}
            target={web ? "_blank" : undefined}
            rel="noreferrer noopener"
            title={n.href}
            onClick={(e) => {
              if (n.href.startsWith("#")) {
                e.preventDefault();
                (e.currentTarget.closest(".md")?.querySelector(`[id="${CSS.escape(n.href.slice(1))}"]`) as HTMLElement | null)?.scrollIntoView({ block: "start" });
              } else {
                e.preventDefault();
                // The desktop window opens no second window, so a web page goes to the browser.
                if (web) openLink(n.href).catch(() => {});
                else x.links.follow(n.href);
              }
            }}
          >
            {inl(n.c, x)}
          </a>
        );
      }
    }
  });
}

function block(b: Block, key: number, x: Ctx): ReactNode {
  switch (b.t) {
    case "h": {
      const H = `h${Math.min(b.level + 1, 6)}` as "h2";
      return <H key={key} id={b.id}>{inl(b.c, x)}</H>;
    }
    case "p":
      return <p key={key}>{inl(b.c, x)}</p>;
    case "code":
      return <pre key={key} className="md-code"><code>{b.v}</code></pre>;
    case "quote":
      return <blockquote key={key}>{b.c.map((c, i) => block(c, i, x))}</blockquote>;
    case "hr":
      return <hr key={key} />;
    case "table":
      return (
        <div key={key} className="md-table">
          <table>
            <thead>
              <tr>{b.head.map((c, i) => <th key={i} style={{ textAlign: b.align[i] ?? undefined }}>{inl(c, x)}</th>)}</tr>
            </thead>
            <tbody>
              {b.rows.map((r, j) => (
                <tr key={j}>{r.map((c, i) => <td key={i} style={{ textAlign: b.align[i] ?? undefined }}>{inl(c, x)}</td>)}</tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    case "list": {
      const items = b.items.map((it, i) => {
        if (it.check === null) return <li key={i}>{inl(it.c, x)}{it.sub.map((c, k) => block(c, k, x))}</li>;
        const on = x.ticks[it.box] ?? it.check;
        return (
          <li key={i} className={`md-task${on ? " done" : ""}`}>
            <label>
              <input type="checkbox" checked={on} onChange={(e) => x.onTick(it.box, e.target.checked)} aria-label={plain(it.c)} />
              <span>{inl(it.c, x)}</span>
            </label>
            {it.sub.map((c, k) => block(c, k, x))}
          </li>
        );
      });
      const tasks = b.items.some((it) => it.check !== null);
      return b.ordered ? <ol key={key} start={b.start} className={tasks ? "md-tasks" : undefined}>{items}</ol> : <ul key={key} className={tasks ? "md-tasks" : undefined}>{items}</ul>;
    }
  }
}
