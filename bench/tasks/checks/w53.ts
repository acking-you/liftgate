import { parseDayKey as parse,dayKey } from "./src/lib/days"
function is(s:string,day:string) {
 const t=parse(s)
 return t!==null&&t===parse(day)&&dayKey(t)===day&&new Date(t).getHours()===0
}
export default [
 ()=>is("2026-W01-1","2025-12-29")&&is("2026-W01-7","2026-01-04"),
 ()=>is("2020-W53-7","2021-01-03")&&is("2026-W53-4","2026-12-31"),
 ()=>["2025-W53-4","2024-W53-1","2025-W00-1","2024-W54-3"].every(k=>parse(k)===null),
 ()=>is("2024-W09-4","2024-02-29")&&is("2023-W15-7","2023-04-16"),
 ()=>["2025-W3-1","2025-w03-2","2025-W03-0","2024-W12-8"," 2025-W13-1","2023-W01"].every(k=>parse(k)===null),
 ()=>is("2026-02-28","2026-02-28")&&parse("2026-02-29")===null
]
