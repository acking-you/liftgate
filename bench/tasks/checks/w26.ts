import * as api from "./src/lib/harness"
import {msg} from './src/lib/i18n'
const h=api.harnessMeta,m=api.orchestratorModeLabel,a=api.sortHarnessIds
export default [
()=>a(['q','pi','z','codex','pi','omp']).join()==='codex,omp,pi,q,z',
()=>a(new Set([...api.HARNESS_ORDER].reverse())).join()===api.HARNESS_ORDER.join()&&a(Object.freeze(['pi','codex']))[0]==='codex',
()=>h("codex").label==='Codex'&&h("omp").color==='var(--lg-s4)'&&h("x").label==='x'&&h('x').color==='var(--lg-s-neutral)',
()=>h(null).id==='unknown'&&h(undefined).label===msg().common.harnessUnknown&&h('').id==='unknown',
()=>m('claude_bash_first')===msg().common.modeBashFirst&&m(null)===msg().common.modeDirect&&m('direct')===m(undefined)&&m('other')==='other',
()=>['codex_exec','claude_repl','opencode_execute_full','opencode_execute','omp_eval','pi_codemode','pi_codemode_only','dsh_run_code'].map(m).join()==='exec,REPL,execute · Full,execute · JS,eval,codemode,codemode · only,run_code'
]
