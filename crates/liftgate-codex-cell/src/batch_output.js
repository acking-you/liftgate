// Keep each source line addressable in a spill. With terminal controls,
// quote lines separately so a single diagnostic can still be recovered.
const rows = results.map(r => {
  if (r.status === "rejected") return JSON.stringify({error: String(r.reason)});
  const {output, ...meta} = r.value ?? {};
  if (typeof output !== "string") return JSON.stringify(r.value) ?? String(r.value);
  // Completed successes need no per-chunk trace in the model context.
  // Keep the token count, exit code, and all error or live-session metadata.
  if (meta.exit_code === 0 && meta.session_id == null && meta.error == null) {
    delete meta.chunk_id;
    delete meta.wall_time_seconds;
  }
  if (/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]|\r(?!\n)/.test(output)) {
    meta.output_encoding = "JSON string per line";
    const lines = output.split("\n").map(s => JSON.stringify(s)).join("\n");
    return JSON.stringify(meta) + "\n" + lines.replace(/[\x7f-\x9f]/g, c =>
      "\\u00" + c.charCodeAt(0).toString(16));
  }
  return JSON.stringify(meta) + "\n" + output;
});

// Leave room for framing and notices within the client's 24,000 tokens.
// A UTF-16 code unit costs at most three UTF-8 bytes.
const width = c => c <= "\x7f" ? 1 : c <= "\u07ff" ? 2 : c.length === 1 ? 3 : 4;
let budget = 90000;
if (rows.reduce((n, s) => n + s.length, 0) * 3 > budget) {
  const sizes = rows.map(s => {
    let n = 0;
    for (const c of s) n += width(c);
    return n;
  });
  // Keep short results whole. Split the remaining bytes evenly, preserving
  // both ends of large results without allocating arrays of code points.
  let left = rows.length;
  for (const i of [...rows.keys()].sort((a, b) => sizes[a] - sizes[b])) {
    const share = Math.min(sizes[i], Math.floor(budget / left--));
    budget -= share;
    if (share === sizes[i]) continue;
    const edge = Math.floor((share - 5) / 2);
    let head = 0, tail = 0, n = 0;
    for (const c of rows[i]) {
      if (n >= sizes[i] - edge) break;
      n += width(c);
      tail += c.length;
      if (n <= edge) head = tail;
    }
    rows[i] = "[exec truncated the middle of this item. Narrow the command for details.]\n"
      + rows[i].slice(0, head) + "\n…\n" + rows[i].slice(tail);
  }
}
for (const row of rows) text(row);
