import * as api from "./src/lib/agents"
const base="https://host.invalid"
const get=(keyed=true)=>api.connectSnippets(base,keyed)
const env="$"+"{LIFTGATE_API_KEY}"
const mcp=(x:any,i:number)=>JSON.parse(x.json[i].text).mcpServers.liftgate
export default [
()=>{const x=get();return api.CONNECT_TABS.every(t=>x[t].length>0)&&x.launcher.map(s=>s.text).join()==="lg cx --mcp,lg cc --mcp,lg oc --mcp,lg omp --mcp,lg pi --mcp,lg dsh --mcp"},
()=>{const x=get().codex[0];return x.title==="~/.codex/config.toml"&&x.text.includes("[mcp_servers.liftgate]")&&/command\s*=\s*["']lg["']/.test(x.text)&&/args\s*=\s*\[\s*["']mcp["']/.test(x.text)},
()=>{const t=get().claude.map(s=>s.text);return t.some(s=>s.includes("lg mcp"))&&t.some(s=>s.includes(base+"/mcp")&&s.includes("Authorization: Bearer $LIFTGATE_API_KEY"))},
()=>{const x=get().opencode[0],m=JSON.parse(x.text).mcp.liftgate;return x.title==="opencode.json"&&m.type==='local'&&m.command.join(" ")==="lg mcp"},
()=>{const x=get(),p=[0,1].map(i=>mcp(x,i));return p.some(o=>o.url===base+"/mcp"&&o.headers?.Authorization==="Bearer "+env)&&p.some(o=>o.command==="lg"&&o.args.join()==="mcp")&&!JSON.stringify(get(false)).includes("LIFTGATE_API_KEY")},
()=>{const lines=get().rest.map(s=>s.text).join("\n").trim().split("\n");return lines.length===4&&["guide","guide/changesets","routing","telemetry/quota/estimates"].every((p,i)=>lines[i].includes(base+"/api/"+p)&&lines[i].includes("Authorization: Bearer $LIFTGATE_API_KEY")&&lines[i].includes("X-Liftgate-Client: agent")===(i>=2))}
]
