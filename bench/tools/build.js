// Produce one portable, offline HTML file. The server only serves this one page.
import { mkdir } from "node:fs/promises";

const read = (name) => Bun.file(name).text();
const dev = process.argv.includes("--serve");
const notices = await Promise.all([
  read("../web/THIRD_PARTY_NOTICES.txt"),
  ...["lucide-react", "react", "react-dom", "scheduler"].map((name) =>
    read(`node_modules/${name}/LICENSE`).then((text) => name + "\n" + text),
  ),
]);

async function render() {
  const { Arm } = (await Bun.file("openapi.json").json()).components.schemas;
  const result = await Bun.build({
    entrypoints: ["src/app.tsx"],
    target: "browser",
    minify: !dev,
    sourcemap: "none",
    define: {
      "process.env.NODE_ENV": JSON.stringify(dev ? "development" : "production"),
      BENCH_ARM_FIELDS: JSON.stringify(Object.keys(Arm.properties)),
    },
  });
  if (!result.success) throw new AggregateError(result.logs, "Bundle failed");
  const js = await result.outputs[0].text();
  return `<!doctype html>
<html lang="zh-CN"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'">
<title>Liftgate Bench</title>
<style>${await read("../web/src/theme.css")}\n${await read("src/style.css")}</style>
</head><body><div id="root"></div>
<script>${js.replace(/<\/script/gi, "<\\/script")}</script>
<!-- ${notices.join("\n").replaceAll("--", "–")} -->
</body></html>`;
}

if (dev) {
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: Number(process.env.PORT ?? 5176),
    async fetch(request) {
      if (new URL(request.url).pathname !== "/") return new Response(null, { status: 404 });
      return new Response(await render(), {
        headers: { "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store" },
      });
    },
  });
  console.log(server.url.href);
} else {
  await mkdir("dist", { recursive: true });
  await Bun.write("dist/index.html", await render());
}
