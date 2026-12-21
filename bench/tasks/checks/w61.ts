import { parsePatch as parse } from "./src/lib/toolcalls"
const raw="--- old name\n+++ new name\n@@ -1 +1 @@\n-before\n+after"
const pair="--- /dev/null\n+++ b/new\n@@ -0,0 +1 @@\n+x"
const git="diff --git a/a b/a\nindex 1..2\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-old\n+new"
export default [
 ()=>{const p=parse(raw);return p.files===1&&p.added===1&&p.removed===1&&p.lines.slice(0,2).every(l=>l.kind==="file")},
 ()=>{const p=parse(raw+"\n"+pair);return p.files===2&&p.removed===1&&p.added===2},
 ()=>parse(pair).files===1&&parse("--- a/x\n+++ /dev/null\n@@ -1 +0,0 @@\n-y").removed===1,
 ()=>parse(git).files===1&&parse(git).added===1&&parse(git+"\n"+git).files===2,
 ()=>{const p=parse("*** Begin Patch\n*** Update File: a\n@@\n-X\n+Z\n*** End Patch");return p.files===1&&p.removed===1&&p.added===1},
 ()=>parse(raw).lines.map(l=>l.text).join("\n")===raw&&parse("+added\n-removed").files===0
]
