const p:any=await import("./src/lib/provider")
const cmd=(driver:string,method:string,upstream?:string,isNew=false)=>p.signInCommand({id:"dev",driver,method,upstream,isNew})
export default [
 ()=>p.isBuiltinProvider({id:"omp"})&&p.driverLabel("omp_rpc")==="Oh My Pi"&&p.providerMeta("omp").short==="omp"&&p.providerMeta("omp").label.includes("Oh My Pi"),
 ()=>p.sortProviderIds(["abc","pi","omp","agy"]).join(",")==="agy,omp,pi,abc"&&p.opensLoginTerminal({driver:"omp_rpc",auth_source:"cli/none"}),
 ()=>p.loginCommand("work","omp_rpc",true)==="lg provider login work --omp-provider <provider>"&&cmd("omp_rpc","api_key","alpha",true)==="lg provider login dev --driver omp_rpc --omp-provider alpha --pi-api-key",
 ()=>cmd("omp_rpc","cli_device_code")==="lg provider login dev --omp-provider <provider> --no-browser"&&cmd("pi_rpc","api_key","alpha")==="lg provider login dev --pi-provider alpha --pi-api-key",
 ()=>cmd("codebuddy_acp","cli_device_code","public")==="lg provider login dev --cli --codebuddy-site public --no-browser"&&cmd("codebuddy_acp","cli_oauth","x")==="lg provider login dev --cli --codebuddy-site x",
 ()=>cmd("codebuddy_acp","cli_oauth","internal")==="lg provider login dev --cli"&&cmd("codebuddy_acp","cli_oauth","")==="lg provider login dev --cli"&&cmd("codebuddy_acp","env_var","a")==="lg provider login dev --env <VAR>"
]
