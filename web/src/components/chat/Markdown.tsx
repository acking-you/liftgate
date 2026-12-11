import * as React from "react";
import { memo } from "react";
import { CodeBlock } from "@/components/CodeBlock";
import type { CodeLanguage } from "@/lib/highlight";

/**
 * Markdown as models write it: headings, paragraphs, lists, quotes, tables, rules, fenced code
 * and the usual inline marks. Built as React elements, never as HTML, so a reply cannot inject
 * markup; links open only http(s) and mailto addresses.
 */

type Block =
  | { kind: "heading"; level: number; text: string }
  | { kind: "paragraph"; text: string }
  | { kind: "code"; lang: string; code: string }
  | { kind: "quote"; blocks: Block[] }
  | { kind: "list"; ordered: boolean; start: number; items: Block[][] }
  | { kind: "table"; align: Array<"left" | "center" | "right" | null>; head: string[]; rows: string[][] }
  | { kind: "rule" };

const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([^\s`]*)[^`]*$/;
const HEADING = /^ {0,3}(#{1,6})(?:[ \t]+|$)(.*)$/;
const RULE = /^ {0,3}([-*_])(?:\s*\1){2,}\s*$/;
const QUOTE = /^ {0,3}>\s?(.*)$/;
const ITEM = /^( {0,12})([-*+]|\d{1,9}[.)])\s+(.*)$/;
const TABLE_SEP = /^\s*\|?\s*:?-{1,}:?\s*(\|\s*:?-{1,}:?\s*)*\|?\s*$/;

function cells(line: string): string[] {
  let body = line.trim();
  if (body.startsWith("|")) body = body.slice(1);
  if (body.endsWith("|") && !body.endsWith("\\|")) body = body.slice(0, -1);
  const out: string[] = [];
  let cell = "";
  for (let i = 0; i < body.length; i += 1) {
    const ch = body[i];
    if (ch === "\\" && body[i + 1] === "|") {
      cell += "|";
      i += 1;
    } else if (ch === "|") {
      out.push(cell.trim());
      cell = "";
    } else {
      cell += ch;
    }
  }
  out.push(cell.trim());
  return out;
}

function startsBlock(line: string, next: string | undefined): boolean {
  return (
    FENCE.test(line) ||
    HEADING.test(line) ||
    RULE.test(line) ||
    QUOTE.test(line) ||
    ITEM.test(line) ||
    (line.includes("|") && next !== undefined && TABLE_SEP.test(next) && next.includes("-"))
  );
}

function indentOf(line: string): number {
  const match = /^ */.exec(line);
  return match ? match[0].length : 0;
}

export function parseBlocks(source: string): Block[] {
  const lines = source.replace(/\r\n?/g, "\n").replace(/\t/g, "    ").split("\n");
  const blocks: Block[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i] ?? "";
    if (line.trim() === "") {
      i += 1;
      continue;
    }

    const fence = FENCE.exec(line);
    if (fence) {
      const marker = fence[1] ?? "```";
      const indent = indentOf(line);
      const body: string[] = [];
      i += 1;
      while (i < lines.length) {
        const current = lines[i] ?? "";
        if (current.trim().startsWith(marker[0]!.repeat(marker.length)) && current.trim().replace(/[`~]/g, "") === "") {
          i += 1;
          break;
        }
        body.push(current.slice(Math.min(indent, indentOf(current))));
        i += 1;
      }
      blocks.push({ kind: "code", lang: (fence[2] ?? "").toLowerCase(), code: body.join("\n") });
      continue;
    }

    const heading = HEADING.exec(line);
    if (heading) {
      // A closing run of #s goes; "C#" keeps its #, since a closing run follows a space.
      const text = (heading[2] ?? "").replace(/[ \t]+#+[ \t]*$/, "").replace(/^#+[ \t]*$/, "").trim();
      blocks.push({ kind: "heading", level: heading[1]?.length ?? 1, text });
      i += 1;
      continue;
    }

    if (RULE.test(line)) {
      blocks.push({ kind: "rule" });
      i += 1;
      continue;
    }

    if (QUOTE.test(line)) {
      const inner: string[] = [];
      while (i < lines.length) {
        const match = QUOTE.exec(lines[i] ?? "");
        if (!match) break;
        inner.push(match[1] ?? "");
        i += 1;
      }
      blocks.push({ kind: "quote", blocks: parseBlocks(inner.join("\n")) });
      continue;
    }

    const item = ITEM.exec(line);
    if (item) {
      const baseIndent = item[1]?.length ?? 0;
      const ordered = /\d/.test(item[2] ?? "");
      const start = ordered ? Number.parseInt(item[2] ?? "1", 10) : 1;
      const items: string[][] = [];
      while (i < lines.length) {
        const current = lines[i] ?? "";
        const match = ITEM.exec(current);
        if (match && (match[1]?.length ?? 0) <= baseIndent + 1 && /\d/.test(match[2] ?? "") === ordered) {
          items.push([match[3] ?? ""]);
          i += 1;
          continue;
        }
        if (current.trim() === "") {
          // A blank line ends the list unless an indented line or another item follows.
          const next = lines[i + 1] ?? "";
          const nextItem = ITEM.exec(next);
          if (indentOf(next) > baseIndent && next.trim() !== "") {
            items[items.length - 1]?.push("");
            i += 1;
            continue;
          }
          if (nextItem && (nextItem[1]?.length ?? 0) <= baseIndent + 1 && /\d/.test(nextItem[2] ?? "") === ordered) {
            i += 1;
            continue;
          }
          break;
        }
        if (indentOf(current) > baseIndent) {
          items[items.length - 1]?.push(current.slice(Math.min(indentOf(current), baseIndent + 2)));
          i += 1;
          continue;
        }
        // A lazy continuation of the item's paragraph.
        if (!startsBlock(current, lines[i + 1])) {
          const last = items[items.length - 1];
          if (last) last[last.length - 1] = `${last[last.length - 1] ?? ""}\n${current.trim()}`;
          i += 1;
          continue;
        }
        break;
      }
      blocks.push({ kind: "list", ordered, start, items: items.map((body) => parseBlocks(body.join("\n"))) });
      continue;
    }

    const next = lines[i + 1];
    if (line.includes("|") && next !== undefined && TABLE_SEP.test(next) && next.includes("-")) {
      const head = cells(line);
      const align = cells(next).map((spec) =>
        spec.startsWith(":") && spec.endsWith(":") ? "center" : spec.endsWith(":") ? "right" : spec.startsWith(":") ? "left" : null,
      );
      const rows: string[][] = [];
      i += 2;
      while (i < lines.length && (lines[i] ?? "").includes("|") && (lines[i] ?? "").trim() !== "") {
        rows.push(cells(lines[i] ?? ""));
        i += 1;
      }
      blocks.push({ kind: "table", align, head, rows });
      continue;
    }

    const para: string[] = [line.trim()];
    i += 1;
    while (i < lines.length) {
      const current = lines[i] ?? "";
      if (current.trim() === "" || startsBlock(current, lines[i + 1])) break;
      para.push(current.trim());
      i += 1;
    }
    blocks.push({ kind: "paragraph", text: para.join("\n") });
  }
  return blocks;
}

/* ---------- Inline ---------- */

function safeHref(raw: string): string | null {
  const href = raw.trim();
  return /^(https?:\/\/|mailto:)/i.test(href) ? href : null;
}

const INLINE =
  /(\\[\\`*_{}[\]()#+\-.!|~>])|(`+)([^`]|[\s\S]{0,2000}?[^`])\2(?!`)|(\*\*|__)(?=\S)([^\n]{0,600}?\S)\4|(~~)(?=\S)([^\n]{0,600}?\S)~~|(\*|_)(?=\S)([^\n]{0,600}?\S)\8(?![*\w])|\[([^\]\n]+)\]\(\s*<?((?:[^()\s<>]|\([^()\s]*\))+)>?(?:\s+"[^"]*")?\s*\)|<((?:https?:\/\/|mailto:)[^>\s]+)>|((?:https?:\/\/)[^\s<>()]+[^\s<>().,;:!?'"’”）。，])|(\n)/;

export function renderInline(text: string, keyPrefix = "i", links = true): React.ReactNode[] {
  const out: React.ReactNode[] = [];
  // One scan from a moving offset: slicing the rest on every mark would be quadratic.
  const pattern = new RegExp(INLINE.source, "g");
  let pos = 0;
  let n = 0;
  while (pos < text.length) {
    pattern.lastIndex = pos;
    const match = pattern.exec(text);
    if (!match) {
      out.push(text.slice(pos));
      break;
    }
    if (match.index > pos) out.push(text.slice(pos, match.index));
    if (match[8] === "_" && /\w/.test(text[match.index - 1] ?? "")) {
      // snake_case_names stay as written: an underscore inside a word marks nothing.
      out.push("_");
      pos = match.index + 1;
      continue;
    }
    const key = `${keyPrefix}-${n}`;
    n += 1;
    const [whole, escaped, , code, strong, strongText, , strikeText, em, emText, linkText, linkHref, angle, bare, br] = match;
    if (escaped !== undefined) {
      out.push(escaped.slice(1));
    } else if (code !== undefined) {
      out.push(
        <code className="lg-md-code" key={key}>
          {code.replace(/^ (.*) $/s, "$1")}
        </code>,
      );
    } else if (strong !== undefined && strongText !== undefined) {
      out.push(<strong key={key}>{renderInline(strongText, key, links)}</strong>);
    } else if (strikeText !== undefined) {
      out.push(<del key={key}>{renderInline(strikeText, key, links)}</del>);
    } else if (em !== undefined && emText !== undefined) {
      out.push(<em key={key}>{renderInline(emText, key, links)}</em>);
    } else if (linkText !== undefined && linkHref !== undefined) {
      // Link text never holds another link: an anchor inside an anchor is invalid HTML.
      const href = links ? safeHref(linkHref) : null;
      out.push(
        href ? (
          <a key={key} href={href} target="_blank" rel="noreferrer noopener">
            {renderInline(linkText, key, false)}
          </a>
        ) : (
          <React.Fragment key={key}>{renderInline(linkText, key, links)}</React.Fragment>
        ),
      );
    } else if ((angle !== undefined || bare !== undefined) && !links) {
      out.push(angle ?? bare);
    } else if (angle !== undefined || bare !== undefined) {
      const url = (angle ?? bare) as string;
      out.push(
        <a key={key} href={url} target="_blank" rel="noreferrer noopener">
          {url}
        </a>,
      );
    } else if (br !== undefined) {
      out.push(<br key={key} />);
    } else {
      out.push(whole);
    }
    pos = match.index + whole.length;
  }
  return out;
}

/* ---------- Blocks ---------- */

const LANGUAGES: Record<string, CodeLanguage> = {
  js: "js",
  jsx: "js",
  ts: "js",
  tsx: "js",
  javascript: "js",
  typescript: "js",
  rust: "js",
  rs: "js",
  go: "js",
  java: "js",
  c: "js",
  cpp: "js",
  "c++": "js",
  cs: "js",
  csharp: "js",
  swift: "js",
  kotlin: "js",
  py: "py",
  python: "py",
  sh: "sh",
  bash: "sh",
  zsh: "sh",
  shell: "sh",
  console: "sh",
  powershell: "sh",
  json: "json",
  jsonc: "json",
  xml: "xml",
  html: "xml",
  svg: "xml",
  vue: "xml",
};

function languageOf(lang: string): CodeLanguage {
  return LANGUAGES[lang] ?? "text";
}

function BlockView({ block, id, tight }: { block: Block; id: string; tight?: boolean }): React.JSX.Element {
  switch (block.kind) {
    case "heading": {
      const Tag = `h${Math.min(6, Math.max(1, block.level))}` as "h1";
      return <Tag className="lg-md-h">{renderInline(block.text, id)}</Tag>;
    }
    case "paragraph":
      return tight ? <>{renderInline(block.text, id)}</> : <p>{renderInline(block.text, id)}</p>;
    case "code":
      return (
        <div className="lg-md-pre">
          <CodeBlock
            code={block.code}
            language={languageOf(block.lang)}
            title={block.lang || undefined}
            maxHeight={520}
          />
        </div>
      );
    case "quote":
      return (
        <blockquote>
          <Blocks blocks={block.blocks} id={id} />
        </blockquote>
      );
    case "rule":
      return <hr />;
    case "list": {
      const items = block.items.map((item, idx) => {
        const only = item.length === 1 && item[0]?.kind === "paragraph";
        return (
          // Item order is the identity: the text is rendered as written.
          <li key={idx}>
            {only && item[0] ? (
              <BlockView block={item[0]} id={`${id}-${idx}`} tight />
            ) : (
              <Blocks blocks={item} id={`${id}-${idx}`} />
            )}
          </li>
        );
      });
      return block.ordered ? (
        <ol start={block.start === 1 ? undefined : block.start}>{items}</ol>
      ) : (
        <ul>{items}</ul>
      );
    }
    case "table":
      return (
        <div className="lg-md-table">
          <table>
            <thead>
              <tr>
                {block.head.map((cell, idx) => (
                  <th key={idx} style={{ textAlign: block.align[idx] ?? undefined }}>
                    {renderInline(cell, `${id}-h${idx}`)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {block.rows.map((row, r) => (
                <tr key={r}>
                  {block.head.map((_, c) => (
                    <td key={c} style={{ textAlign: block.align[c] ?? undefined }}>
                      {renderInline(row[c] ?? "", `${id}-${r}-${c}`)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
  }
}

function Blocks({ blocks, id }: { blocks: Block[]; id: string }): React.JSX.Element {
  return (
    <>
      {blocks.map((block, idx) => (
        <BlockView block={block} id={`${id}.${idx}`} key={idx} />
      ))}
    </>
  );
}

/**
 * One top-level block, drawn again only when its own text changes: while a reply streams,
 * only its last block grows, so the blocks above it are not formatted again on every delta.
 */
const TopBlock = memo(
  function TopBlock({ block, id }: { block: Block; id: string; signature: string }): React.JSX.Element {
    return <BlockView block={block} id={id} />;
  },
  (prev, next) => prev.signature === next.signature && prev.id === next.id,
);

/** A reply's text as formatted markdown. */
export const Markdown = memo(function Markdown({ text }: { text: string }): React.JSX.Element {
  const blocks = parseBlocks(text);
  return (
    <div className="lg-md">
      {blocks.map((block, idx) => (
        <TopBlock block={block} id={`b.${idx}`} key={idx} signature={JSON.stringify(block)} />
      ))}
    </div>
  );
});
