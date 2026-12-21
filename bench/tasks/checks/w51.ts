import { formatDurationMs as show } from "./src/lib/format"
export default [
 ()=>show(7500000)==="2h 5m"&&show(3600000)==="1h 0m",
 ()=>show(97200000)==="1d 3h"&&show(86400000)==="1d 0h",
 ()=>show(119750)==="2m 0s"&&show(3599700)==="1h 0m",
 ()=>show(59990)==="1m 0s"&&show(60000)==="1m 0s"&&show(58975)==="59.0 s",
 ()=>[undefined,null,-1,NaN,Infinity].every(x=>show(x)==="—"),
 ()=>show(0)==="0 ms"&&show(234)==="234 ms"&&show(10400)==="10.4 s"
]
