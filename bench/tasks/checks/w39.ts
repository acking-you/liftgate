import {providerBrand as brand,monogram} from "./src/components/Brand"
import {usesVendorEndpoint as vendor} from "./src/lib/provider"
const p=(endpoint?:string,driver="openai_responses")=>({endpoint,driver} as any)
export default [
()=>!vendor(p("https://fakeopenai.com"))&&!vendor(p("https://openai.com.liftgate.invalid"))&&brand(p("https://example.org/v1"))===null,
()=>brand(p())==="openai"&&vendor(p("https://OPENAI.com/v1"))&&brand(p("https://api.openai.com:443/v1"))==="openai",
()=>brand(p("https://api.anthropic.com","anthropic_messages"))==="anthropic"&&brand(p("https://generativelanguage.googleapis.com","google_gemini"))==="gemini",
()=>brand(p("bad"))===null&&brand(p("https://example.org","codex_app_server"))==="codex"&&!vendor(p(undefined,"codex_app_server")),
()=>monogram("my-vllm")==="MV"&&monogram("实例 #7")==="实7"&&monogram("  /  ")==="?",
()=>monogram("generic")==="Ge"&&monogram("x")==="X"&&monogram("mini llm tool")==="ML"
]
