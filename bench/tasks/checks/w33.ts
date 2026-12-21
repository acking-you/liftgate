import {parseArg as p,routingHash as h} from "./src/components/routing/nav"
export default [
()=>p('sessions/app/a/b').sub==='app/a/b'&&p('sessions/app/a/b').tab==='sessions',
()=>p('future/k').tab==='overview'&&p('future/k').sub==='k',
()=>p(null).sub===null&&p('').tab==='overview'&&p('traces').sub===null,
()=>h("overview")==="#/routing"&&h("overview","a")==="#/routing/overview/a",
()=>h("harnesses","cli/a")==="#/routing/harnesses/cli/a"&&h("graphs")==="#/routing/graphs",
()=>p(h("traces","a//尾/").slice(10)).sub==="a//尾/"&&p("graphs/").sub===""
]
