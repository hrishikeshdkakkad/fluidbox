"use client";

import { useMemo, useState } from "react";
import { Copy, Download } from "lucide-react";
import { parseMarkdown } from "../lib/markdown";
import { InlineMarkdown, InlineNodes } from "./bits";

export function RunReport({ text, id, title = "Result" }: { text: string; id: string; title?: string }) {
  const blocks = useMemo(() => parseMarkdown(text), [text]);
  const [message, setMessage] = useState("");
  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
      setMessage("Copied");
    } catch { setMessage("Copy unavailable. Select the text or download the report."); }
  }
  function download() {
    const anchor = document.createElement("a");
    const url = URL.createObjectURL(new Blob([text], { type: "text/markdown;charset=utf-8" }));
    anchor.href = url;
    anchor.download = "run-" + id + (title === "Last agent message" ? "-message" : "") + ".md";
    anchor.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }

  return (
    <article className="panel run-report" id={title === "Last agent message" ? "run-message" : "run-result"}>
      <header className="block-heading">
        <h2>{title}</h2>
        <div className="report-actions">
          <span role="status">{message}</span>
          <button className="btn sm ghost" type="button" onClick={copy}><Copy size={15} />Copy</button>
          <button className="btn sm" type="button" onClick={download}><Download size={15} />Download</button>
        </div>
      </header>
      <div className="report-body">
        {blocks.map((block, i) => {
          switch (block.kind) {
            case "heading": {
              const Heading = block.level <= 2 ? "h3" : "h4";
              return <Heading key={i}><InlineMarkdown text={block.text} /></Heading>;
            }
            case "paragraph": return <p key={i}><InlineNodes nodes={block.inline} /></p>;
            case "quote": return <blockquote key={i}><InlineNodes nodes={block.inline} /></blockquote>;
            case "code": return <pre key={i}><code>{block.text}</code></pre>;
            case "rule": return <hr key={i} />;
            case "list": {
              const List = block.ordered ? "ol" : "ul";
              return <List key={i}>{block.items.map((nodes, index) =>
                <li key={index}><InlineNodes nodes={nodes} /></li>)}</List>;
            }
            case "table": return (
              <div className="report-table" key={i} tabIndex={0}>
                <table>
                  <thead><tr>{block.header.map((nodes, index) =>
                    <th scope="col" key={index}><InlineNodes nodes={nodes} /></th>)}</tr></thead>
                  <tbody>{block.rows.map((row, index) => <tr key={index}>
                    {row.map((nodes, cell) => <td key={cell}><InlineNodes nodes={nodes} /></td>)}
                  </tr>)}</tbody>
                </table>
              </div>
            );
          }
        })}
      </div>
    </article>
  );
}
