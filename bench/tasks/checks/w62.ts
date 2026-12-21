import { filterOperations as filter } from "./src/lib/agents"
const rows=[
 {id:"a",tag:"Usage",method:"GET",path:"/api/usage",mcp_tool:"read_usage",summary:"red alias:one"},
 {id:"b",tag:"Usage",method:"POST",path:"/api/usage/reload",mcp_tool:"refresh",summary:"blue get"},
 {id:"c",tag:"UsageOld",method:"GET",path:"/usage",mcp_tool:null,summary:"tool refresh"}
]
const ids=(q:string,t="")=>filter(rows as any,q,t).map(o=>o.id).join("")
export default [
 ()=>ids("METHOD:get path:/API")==="a"&&ids("method:ge")==="",
 ()=>ids("tool:RESH")==="b"&&ids("tag:uSaGe")==="ab",
 ()=>ids("-method:post -tool:read")==="c"&&ids("-blue")==="ac",
 ()=>ids("usage -path:reload","Usage")==="a"&&ids("method:GET","UsageOld")==="c",
 ()=>ids("alias:one")==="a"&&ids("tool: method:")==="abc",
 ()=>ids(" GET   usage ")==="abc"&&ids("","Usage")==="ab"
]
