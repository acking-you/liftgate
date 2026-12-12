import * as React from "react";
import { memo } from "react";
import { lexer, type MarkedToken, type Token } from "marked";
import { CodeBlock, ProseBlock } from "@/components/CodeBlock";
import type { CodeLanguage } from "@/lib/highlight";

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

// Only use the GFM lexer. Model HTML stays text, remote images never load,
// and links use an explicit protocol list even in nested lists and tables.
function tokens(items: Token[], depth: number): React.ReactNode {
  if (depth > 32) return items.map((item) => item.raw).join("");
  return items.map((item, i) => (
    <React.Fragment key={i}>{renderToken(item as MarkedToken, depth + 1)}</React.Fragment>
  ));
}

function renderToken(item: MarkedToken, depth: number): React.ReactNode {
  switch (item.type) {
    case "space":
    case "def":
      return null;
    case "br":
      return <br />;
    case "hr":
      return <hr />;
    case "strong":
      return <strong>{tokens(item.tokens, depth)}</strong>;
    case "em":
      return <em>{tokens(item.tokens, depth)}</em>;
    case "del":
      return <del>{tokens(item.tokens, depth)}</del>;
    case "codespan":
      return <code className="lg-md-code">{item.text}</code>;
    case "code": {
      const lang = item.lang?.split(/\s+/)[0]?.toLowerCase() ?? "";
      return (
        <div className="lg-md-pre">
          <CodeBlock
            code={item.text}
            language={Object.hasOwn(LANGUAGES, lang) ? LANGUAGES[lang] : "text"}
            title={lang || undefined}
            maxHeight={480}
          />
        </div>
      );
    }
    case "text":
      return item.tokens ? tokens(item.tokens, depth) : item.text;
    case "escape":
      return item.text;
    case "html":
      return item.block ? <p className="whitespace-pre-wrap">{item.text}</p> : item.text;
    case "image":
      return item.text || item.title || "▧";
    case "link": {
      const label = tokens(item.tokens, depth);
      if (!/^(?:https?:\/\/|mailto:)/i.test(item.href)) return label;
      return (
        <a href={item.href} title={item.title ?? item.href} target="_blank" rel="noopener noreferrer">
          {label}
        </a>
      );
    }
    case "heading": {
      const Tag = ("h" + item.depth) as "h1" | "h2" | "h3" | "h4" | "h5" | "h6";
      return <Tag className="lg-md-h">{tokens(item.tokens, depth)}</Tag>;
    }
    case "paragraph":
      return <p>{tokens(item.tokens, depth)}</p>;
    case "blockquote":
      return <blockquote>{tokens(item.tokens, depth)}</blockquote>;
    case "checkbox":
      return <input type="checkbox" checked={item.checked} disabled readOnly />;
    case "list": {
      const entries = tokens(item.items, depth);
      return item.ordered ? <ol start={item.start || 1}>{entries}</ol> : <ul>{entries}</ul>;
    }
    case "list_item":
      return <li className={item.task ? "lg-md-task" : undefined}>{tokens(item.tokens, depth)}</li>;
    case "table": {
      const row = (cells: typeof item.header) => cells.map((cell, i) => {
        const Cell = cell.header ? "th" : "td";
        return (
          <Cell key={i} scope={cell.header ? "col" : undefined} style={{ textAlign: cell.align ?? "left" }}>
            {tokens(cell.tokens, depth)}
          </Cell>
        );
      });
      return (
        <div className="lg-md-table" tabIndex={0}>
          <table>
            <thead><tr>{row(item.header)}</tr></thead>
            <tbody>{item.rows.map((cells, i) => <tr key={i}>{row(cells)}</tr>)}</tbody>
          </table>
        </div>
      );
    }
  }
}

/** Keep older turns memoized while the current answer streams. Extremely long
 * or malformed replies remain readable and copyable without a huge element tree. */
export const Markdown = memo(function Markdown({ text }: { text: string }): React.JSX.Element {
  if (text.length > 192 * 1024) return <ProseBlock text={text} />;
  try {
    return <div className="lg-md">{tokens(lexer(text, { gfm: true, breaks: true }), 0)}</div>;
  } catch {
    return <ProseBlock text={text} />;
  }
});
