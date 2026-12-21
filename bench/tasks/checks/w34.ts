import {intervalChoices as options, TARGET_HARNESS as map, INTERVAL_PRESETS as presets} from "./src/lib/autoUpdate"
const regular='5,15,30,60,120,360,720,1440'
export default [
()=>options(37).join()==="5,15,30,37,60,120,360,720,1440",
()=>[5,30,1440].every(x=>options(x).join()===regular),
()=>[4,1441,-1,0,34.7,NaN,Infinity].every(x=>options(x).join()===regular),
()=>{const a=options(6);a.length=0;return presets.join()===regular&&options(7)[1]===7},
()=>map.codex==="codex"&&map.claude==="claude-code"&&map.opencode==="opencode",
()=>map.omp==="omp"&&map.pi==="pi"&&map.dsh==="dsh"&&Object.keys(map).length===6
]
