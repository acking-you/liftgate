import * as api from "./src/lib/provider"
const p=(id:string,driver:string,active=false,extra={})=>({id,driver,active,...extra} as any)
const seq=(list:any[])=>api.sortProviders(list).map(x=>x.id).join()
export default [
()=>seq([p('c','google_gemini'),p('a','agy_acp'),p('d','foo'),p('b','openai_responses')])==='a,b,c,d',
()=>seq([p('x','z',true),p('y','a'),p('z','pi_rpc')])==='z,y,x',
()=>seq([p('a','pi_rpc'),p('z','pi_rpc',false,{builtin:true}),p('b','pi_rpc',true)])==='z,b,a',
()=>!api.isBuiltinProvider(p('agy','agy_acp',false,{is_builtin:false,builtin:true}))&&api.isBuiltinProvider(p('x','pi_rpc',false,{builtin:true}))&&api.isBuiltinProvider(p('agy','agy_acp')),
()=>{const a=Object.freeze([p('b','pi_rpc'),p('a','pi_rpc')]);return api.sortProviders(a)[0]===a[1]&&a[0].id==='b'},
()=>{const r=(enabled:boolean,auth_configured:boolean,status?:string)=>api.providerReadiness({enabled,auth_configured,status}as any);return r(false,true)==='disabled'&&r(true,true)==='ready'&&r(true,false)==='missing_credentials'&&r(false,false,'ready')==='ready'}
]
