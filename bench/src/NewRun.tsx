import { quantity, tr } from "./i18n";
import { useEffect, useState } from "react";
import { ArrowUpRight, Check, Play, Terminal } from "lucide-react";
import {
  base,
  byId,
  categories,
  quick,
  tiers,
  tierName,
  categoryName,
  modes,
  clientName,
  efforts,
  harnesses,
  harnessName,
  modelId,
  suites,
  tasks,
} from "./data";
import { CopyButton, Mark, Select, Sheet } from "./ui";
import { ModeHelp } from "./Modes";
import { connected, request, type Service, type Summary } from "./service";

type Scheduled = { task: string; model: string; harness: string; client: string; first: "off" | "on" };
type Catalog = {
  active_provider: string;
  default_model: string | null;
  available_models: { modelId: string; name: string }[];
};

function useModels(port?: number | null) {
  const [catalog, save] = useState<Catalog>();
  const [error, fail] = useState("");
  useEffect(() => {
    if (!port) return;
    const ac = new AbortController();
    void request<Catalog>("/models", undefined, ac.signal)
      .then((data) => {
        if (!ac.signal.aborted) {
          save(data);
          fail("");
        }
      })
      .catch(() => {
        if (!ac.signal.aborted)
          fail(
            tr(
              "暂时无法读取 lg 模型列表，请检查网关或手动输入模型 ID。",
              "Could not load lg models. Check the gateway or enter a model ID.",
            ),
          );
      });
    return () => ac.abort();
  }, [port]);
  return { catalog, error };
}
const promptLanguage = (lang: string) => (lang === "en" ? tr("英文", "English") : tr("中文", "Chinese"));
function Launch({
  matrix,
  service,
}: {
  matrix: { lang: string; [key: string]: unknown };
  service: Service;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [plan, setPlan] = useState<Scheduled[]>();
  const { status } = service;
  if (!connected || !status) return null;
  const storage = status.storage;
  const blocked = !status.lg_port
    ? tr(
        "当前服务没有指定独立网关。启动服务时添加 --lg-port 和实际端口，或使用下方命令单独运行。",
        "No dedicated gateway configured. Start the service with --lg-port and the port number or use the command below.",
      )
    : !status.storage_connected
      ? tr("请先在“运行与存储”中连接可用的存储。", "Connect a storage backend in Runs & storage first.")
      : status.active
        ? tr(
            "已有评测在运行，结束后可启动新任务。",
            "Another evaluation is running. Wait for it to finish.",
          )
        : "";
  async function submit(launch: boolean) {
    setBusy(true);
    setError("");
    try {
      if (launch) {
        const job = await request<Summary>("/runs", matrix);
        service.launched(job.id);
      } else {
        const preview = await request<{ pairs: Scheduled[] }>("/plan", matrix);
        setPlan(preview.pairs);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : tr("无法提交评测", "Could not submit the evaluation"));
    } finally {
      setBusy(false);
    }
  }
  return (
    <>
      <div className="between wrap launch">
        <span>
          {status.lg_port ? "127.0.0.1:" + status.lg_port : tr("未指定网关", "No gateway")} ·{" "}
          {storage.backend === "local" ? tr("本地目录") : "ClickHouse"} · Trace{" "}
          {storage.capture_traces ? tr("开") : tr("关")}
        </span>
        <button className="btn primary" disabled={busy} onClick={() => submit(false)}>
          <Play />
          {tr("预览排程", "Preview schedule")}
        </button>
      </div>
      {storage.recommend_traces && status.storage_connected && (
        <small>
          {tr(
            "已连接 ClickHouse，可在“运行与存储”中开启调用分析。当前仍为关闭。",
            "ClickHouse connected. Trace capture is off. You can enable it in Runs & storage.",
          )}
        </small>
      )}
      {!plan && error && (
        <p role="alert" className="notice">
          {error}
        </p>
      )}
      {plan && (
        <Sheet title={tr("评测排程", "Evaluation schedule")} close={() => setPlan(undefined)}>
          <div className="notice">
            {tr("题面语言", "Prompt language")} · {promptLanguage(matrix.lang)} · {tr("共")}{" "}
            {quantity(plan.length, "对")} · {quantity(plan.length * 2, "次运行")} ·{" "}
            {tr("预览不消耗模型额度。", "Previewing uses no model quota.")}{" "}
            {blocked ||
              tr(
                `正式运行会消耗额度，请确认 127.0.0.1:${status.lg_port} 仅供本次评测使用。`,
                `This run uses model quota. Make sure 127.0.0.1:${status.lg_port} is reserved for this evaluation.`,
              )}
          </div>
          <div className="between wrap">
            <p>
              {tr(
                "每侧使用独立工作区，按以下顺序执行。",
                "Each side runs in a separate workspace in the order shown.",
              )}
            </p>
            <button
              className="btn primary"
              disabled={busy || Boolean(blocked)}
              onClick={() => submit(true)}
            >
              <Play />
              {busy ? tr("正在提交", "Submitting") : tr("开始评测", "Start evaluation")}
            </button>
          </div>
          {error && (
            <div className="notice" role="alert">
              {error}
            </div>
          )}
          <table className="metrics">
            <thead>
              <tr>
                <th>{tr("顺序 / 题号", "Order / task")}</th>
                <th>{tr("模型")}</th>
                <th>{tr("入口")}</th>
                <th>{tr("先运行", "First")}</th>
              </tr>
            </thead>
            <tbody>
              {plan.map((p, i) => (
                <tr key={i}>
                  <td>
                    {i + 1} · {p.task.toUpperCase()}
                  </td>
                  <td>{p.model}</td>
                  <td>
                    {harnessName(p.harness)} {clientName(p.client)}
                  </td>
                  <td>{p.first === "on" ? "CodeMode" : tr("直连")}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </Sheet>
      )}
    </>
  );
}

export function NewRun({
  initial = "codex",
  selection = "quick",
  params,
  service,
}: {
  initial?: string;
  selection?: string;
  params: URLSearchParams;
  service: Service;
}) {
  const [chosen, choose] = useState(harnesses.some((h) => h.id === initial) ? [initial] : []);
  const { catalog, error } = useModels(service.status?.lg_port);
  const [customModel, edit] = useState(params.get("model"));
  const model = customModel ?? catalog?.default_model ?? "";
  const options = catalog?.available_models ?? [];
  const requested = params.get("effort") ?? "";
  const [client, setClient] = useState(
    ["app", "split", "both"].includes(params.get("client") ?? "") ? params.get("client")! : "cli",
  );
  const [effort, setEffort] = useState(efforts.includes(requested) ? requested : "high");
  const [mode, setMode] = useState(params.get("mode") === "strict" ? "strict" : "hybrid");
  const [lang, setLang] = useState(params.get("lang") === "en" ? "en" : "zh");
  const [suite, setSuite] = useState(selection);
  const [customPort, setPort] = useState("28721"),
    [limit, setLimit] = useState(params.get("limit") ?? "540"),
    [seed, setSeed] = useState("141");
  const port = service.status?.lg_port?.toString() ?? customPort;
  const codex = chosen.includes("codex");
  const toggle = (id: string) =>
    choose((ids) => (ids.includes(id) ? ids.filter((k) => k !== id) : [...ids, id]));
  const custom = selection.split(",").filter((k) => byId.has(k));
  const sets: [string, string, string[]][] = [];
  function add(key: string, name: string, ids: string[]) {
    if (ids.length) sets.push([key, name + " · " + quantity(ids.length, "题"), ids]);
  }
  add(custom.join(","), tr("已选", "Selected"), custom);
  add("quick", tr("快速复测", "Quick retest"), quick);
  for (const t of tiers)
    add(
      t.id,
      tierName(t),
      tasks.filter((x) => x.tier === t).map((x) => x.id),
    );
  for (const c of categories)
    add(
      c,
      categoryName(c),
      tasks.filter((t) => t.category === c).map((t) => t.id),
    );
  for (const [k, v] of Object.entries(suites))
    add(
      k,
      v,
      tasks.filter((t) => t.suite === k).map((t) => t.id),
    );
  add(
    "all",
    tr("全部", "All"),
    tasks.map((t) => t.id),
  );
  const ids = sets.find(([key]) => key === suite)?.[2] ?? [];
  const modelIds = model.split(",").map((s) => s.trim());
  const count = ids.length * modelIds.length * 2 * (chosen.length + Number(codex && client === "both"));
  const valid =
    chosen.length > 0 &&
    modelIds.length <= 32 &&
    count <= 10000 &&
    ids.length > 0 &&
    new Set(ids).size === ids.length &&
    modelIds.every((id) => modelId.test(id)) &&
    new Set(modelIds).size === modelIds.length &&
    [port, limit, seed].every((n) => /^\d{1,9}$/.test(n)) &&
    +port > 0 &&
    +port <= 65535 &&
    +limit >= 1 &&
    +limit <= 86400;
  const args = [
    "--tasks",
    suite,
    "--lang",
    lang,
    "--harness",
    chosen.join(","),
    "--model",
    modelIds.join(","),
    ...(codex
      ? ["--client", client, "--effort", effort, ...(mode === "strict" ? ["--strict"] : [])]
      : []),
    "--limit",
    limit,
    "--seed",
    seed,
  ].join(" ");
  return (
    <>
      <div className="page-title">
        <div>
          <h1>{tr("新建评测")}</h1>
          <p>
            {service.status?.lg_port
              ? tr(
                  "预览同题排程，确认后通过本机 lg 运行并保存结果。",
                  "Preview the pairs, then confirm to run via local lg and save the results.",
                )
              : tr(
                  "生成成对运行命令。预览计划不调用模型。",
                  "Generate paired trial commands. Previewing calls no models.",
                )}
          </p>
        </div>
      </div>
      {params.has("model") && (
        <div className="notice">
          {tr(
            "已带入所选记录的题号、模型和运行设置。命令使用本地安装的构建与当前标准题面，请核对提供方路由。",
            "Task IDs, models and settings were copied from the selected records. Check the provider route. The local build and current standard prompts will be used.",
          )}
        </div>
      )}
      <section className="card form-card">
        <div className="between">
          <h2>{tr("选择 Harness", "Select harnesses")}</h2>
          <div className="row">
            <small>
              {tr("可多选 · 已选", "Multiple allowed ·")} {chosen.length} {tr("个", "selected")}
            </small>
            <ModeHelp active={codex ? (mode === "strict" ? "strict" : "hybrid") : "native"} />
          </div>
        </div>
        <div className="harness-grid">
          {harnesses.map((h) => (
            <button aria-pressed={chosen.includes(h.id)} key={h.id} onClick={() => toggle(h.id)}>
              <Mark id={h.id} size={21} />
              <div>
                <b>{h.name}</b>
                <small>{h.enabled}</small>
              </div>
              {chosen.includes(h.id) && <Check size={15} />}
            </button>
          ))}
        </div>
        {harnesses
          .filter((h) => chosen.includes(h.id))
          .map((h) => (
            <p key={h.id}>
              <b>{h.name}</b>　{h.detail}
            </p>
          ))}
        <div className="settings">
          <label>
            {tr("模型 ID（可用逗号分隔）", "Model IDs (comma-separated)")}
            <input
              list="model-ids"
              value={model}
              onChange={(e) => edit(e.target.value)}
              placeholder={tr("多个模型用英文逗号分隔", "Separate model IDs with commas")}
            />
            <datalist id="model-ids">
              {options.map(({ modelId, name }) => (
                <option key={modelId} value={modelId}>
                  {name}
                </option>
              ))}
            </datalist>
          </label>
          <div>
            {tr("题面语言", "Prompt language")}
            <Select
              label={tr("题面语言", "Prompt language")}
              value={lang}
              change={setLang}
              options={[
                ["zh", promptLanguage("zh")],
                ["en", promptLanguage("en")],
              ]}
            />
          </div>
          <div>
            {tr("题组")}
            <Select
              label={tr("题组")}
              value={suite}
              change={setSuite}
              options={sets.map(([k, v]) => [k, v])}
            />
          </div>
          {codex && (
            <>
              <div>
                {tr("Codex 入口", "Codex client")}
                <Select
                  label={tr("入口")}
                  value={client}
                  change={setClient}
                  options={[
                    ["cli", "CLI"],
                    ["app", "App Server"],
                    ["split", tr("按语言均分两个入口", "Balance both clients by language")],
                    ["both", tr("CLI 和 App Server 各跑一遍", "Run both CLI and App Server")],
                  ]}
                />
              </div>
              <div>
                {tr("Codex 推理档位", "Codex reasoning effort")}
                <Select
                  label={tr("推理档位", "Reasoning effort")}
                  value={effort}
                  change={setEffort}
                  options={efforts.map((k) => [k, k])}
                />
              </div>
              <div>
                {tr("Codex 开启侧", "Codex with CodeMode")}
                <Select
                  label={tr("开启侧", "CodeMode side")}
                  value={mode}
                  change={setMode}
                  options={[
                    ["hybrid", tr("混合模式", "Hybrid")],
                    ["strict", tr("严格模式", "Strict")],
                  ]}
                />
              </div>
            </>
          )}
          <label>
            {tr("单次时限（秒）", "Trial timeout (seconds)")}
            <input
              type="number"
              min="1"
              max="86400"
              value={limit}
              onChange={(e) => setLimit(e.target.value)}
            />
          </label>
          <label>
            {tr("排程种子", "Schedule seed")}
            <input type="number" min="0" value={seed} onChange={(e) => setSeed(e.target.value)} />
          </label>
          <label>
            {tr("独立本地网关端口", "Dedicated local gateway port")}
            <input
              type="number"
              min="1"
              max="65535"
              value={port}
              readOnly={Boolean(service.status?.lg_port)}
              onChange={(e) => setPort(e.target.value)}
            />
          </label>
        </div>
        <p>
          {tr(
            "题面语言独立于界面语言。只有实际题面相同的结果才会配对比较。",
            "The prompt language is independent of the interface. Only identical prompts are matched.",
          )}{" "}
          {catalog && (
            <>
              {tr("lg 当前提供方", "Current provider")} {catalog.active_provider}·{" "}
              {quantity(options.length, "个模型")} ·{" "}
            </>
          )}
          {tr(
            "请使用网关已配置的模型 ID，多个模型用英文逗号分隔。",
            "Use model IDs configured in the gateway. Separate them with commas.",
          )}
          {chosen.some((id) => id !== "codex") &&
            tr(
              "除 Codex 外，使用各 CLI 和模型的默认推理档位。",
              "Other clients use their default model effort.",
            )}
        </p>
        {error && <div className="notice">{error}</div>}
      </section>
      <section className="card form-card">
        <div className="between wrap">
          <h2 className="row">
            <Terminal />
            {tr("运行清单", "Run summary")}
          </h2>
          <small>
            {tr("源码", "Source")} {base.slice(0, 8)}
          </small>
        </div>
        {valid ? (
          <>
            <p>
              {quantity(ids.length, "题")} · {quantity(modelIds.length, "个模型")} ·{" "}
              {quantity(count / 2, "对")} · {count}{" "}
              {tr(
                "次运行。每次从独立工作区和会话开始。",
                "trials. Each starts in a fresh workspace and session.",
              )}
              {modelIds.length > 1 &&
                tr(
                  "各模型使用同一组任务和入口，可在模型对比页查看能力与费用。",
                  "All models use the same tasks and clients. Compare capability and cost in Models.",
                )}
              {codex && " " + (mode === "strict" ? modes.strict.description : modes.hybrid.description)}
            </p>
            <div className="tag-row">
              {ids.slice(0, 12).map((id) => (
                <a href={"#/tasks/" + id} key={id}>
                  {id.toUpperCase()}
                </a>
              ))}
              {ids.length > 12 && <span>+{ids.length - 12}</span>}
            </div>
            <Launch
              key={JSON.stringify([args, port, service.status?.storage_revision])}
              service={service}
              matrix={{
                tasks: suite,
                lang,
                models: modelIds,
                harnesses: chosen,
                limit: +limit,
                seed: +seed,
                ...(codex ? { client, effort, strict: mode === "strict" } : {}),
              }}
            />
            {["plan", "run"].map((op, i) => {
              const command = "lg-bench " + op + " " + args + (i ? " --lg-port " + port : "");
              return (
                <div key={op} className="command">
                  <div className="between">
                    <h3>
                      {i
                        ? tr("2　执行并独立验收", "2　Run and verify independently")
                        : tr("1　预览排程，不调用模型", "1　Preview without calling a model")}
                    </h3>
                    <CopyButton text={command} label={tr("复制命令")} />
                  </div>
                  <pre>{command}</pre>
                </div>
              );
            })}
            <p>
              {tr(
                "也可在 Liftgate 仓库根目录执行上述命令。先按 bench/README.md 初始化子模块、依赖和独立网关。 第二步会消耗模型额度，结果保存在配置的存储中，可用",
                "You can also run these commands from the Liftgate repository root. Set up submodules, dependencies and a dedicated gateway as described in bench/README.md. Step 2 uses quota and saves results to your configured storage. Run",
              )}{" "}
              <code>lg-bench report &lt;ID&gt;</code> {tr("导出。", "to export.")}
            </p>
          </>
        ) : (
          <div className="notice">
            {tr(
              "请检查 Harness、模型 ID、题组、时限、端口和种子。每次最多 32 个不同模型、5,000 对。",
              "Check harnesses, model IDs, suite, timeout, port and seed. Max 32 distinct models and 5,000 pairs per run.",
            )}
          </div>
        )}
        <a href="#/methods" className="link">
          {tr("查看评测规则", "View methodology")} <ArrowUpRight size={14} />
        </a>
      </section>
    </>
  );
}
