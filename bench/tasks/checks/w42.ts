import {routeOf} from "./src/views/Proxies"
const route=(p={},o={})=>routeOf(p as any,{default_proxy_id:"d",proxies:[{id:"d"},{id:"x"}],...o} as any)
export default [
()=>route({proxy_id:"deleted"})==="d"&&route({proxy_id:"deleted"},{startup_proxy:"local"})===undefined,
()=>route({proxy_id:"x",force_direct_proxy:true,configured_proxy:"local"},{startup_proxy:"local"})===null,
()=>route({proxy_id:"x",configured_proxy:"local"},{startup_proxy:"local"})==="x",
()=>route({configured_proxy:"local"})===undefined&&route({},{startup_proxy:"local"})===undefined,
()=>route()==="d"&&route({},{default_proxy_id:null})===null,
()=>route({force_direct_proxy:true},{startup_proxy:"local"})===null&&route({proxy_id:"x"},{proxies:[],default_proxy_id:null})===null
]
