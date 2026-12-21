import { useEffect, useState } from "react";
import { ArrowUpRight, Check, Play, Terminal } from "lucide-react";
import {
  base,
  byId,
  categories,
  modes,
  clientName,
  efforts,
  harnesses,
  harnessName,
  modelId,
  models,
  suites,
  tasks,
} from "./data";
import { CopyButton, Mark, Select, Sheet } from "./ui";
import { ModeHelp } from "./Modes";
import { connected, request, type Service, type Summary } from "./service";

type Scheduled = { task: string; model: string; harness: string; client: string; first: "off" | "on" };
type Catalog = {
  active_provider: string;
  available_models: { modelId: string; name: string }[];
  providers: { id: string; default_model: string }[];
  acp_process: { default_model: string };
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
        if (!ac.signal.aborted) fail("暂时无法读取 lg 模型列表，请检查网关或手动输入模型 ID。");
      });
    return () => ac.abort();
  }, [port]);
  return { catalog, error };
}
function Launch({ matrix, service }: { matrix: object; service: Service }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [plan, setPlan] = useState<Scheduled[]>();
  const { status } = service;
  if (!connected) return null;
  if (!status?.lg_port)
    return (
      <div className="notice">
        服务未指定独立网关。可用 <code>lg-bench serve --lg-port 28721</code>{" "}
        启动并指定实际端口，或复制下方命令单独运行。
      </div>
    );
  const storage = status.storage;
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
      setError(e instanceof Error ? e.message : "无法提交评测");
    } finally {
      setBusy(false);
    }
  }
  return (
    <>
      <div className="between wrap launch">
        <span>
          127.0.0.1:{status.lg_port} · {storage.backend === "local" ? "本地目录" : "ClickHouse"} · Trace{" "}
          {storage.capture_traces ? "开" : "关"}
        </span>
        <button
          className="btn primary"
          disabled={busy || Boolean(status.active)}
          onClick={() => submit(false)}
        >
          <Play />
          {status.active ? "运行器忙碌中" : "预览并运行"}
        </button>
      </div>
      {storage.recommend_traces && (
        <small>已连接 ClickHouse，建议使用 --capture-traces 开启调用分析。当前仍为关闭。</small>
      )}
      {!plan && error && (
        <p role="alert" className="notice">
          {error}
        </p>
      )}
      {plan && (
        <Sheet title="确认排程" close={() => setPlan(undefined)}>
          <div className="notice">
            共 {plan.length} 对，预计调用客户端 {plan.length * 2} 次，会消耗模型额度。请确认 127.0.0.1:
            {status.lg_port} 仅供本次评测使用。
          </div>
          <div className="between wrap">
            <p>每侧使用独立工作区，按以下顺序执行。</p>
            <button
              className="btn primary"
              disabled={busy || Boolean(status.active)}
              onClick={() => submit(true)}
            >
              <Play />
              {busy ? "正在提交" : "开始评测"}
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
                <th>顺序 / 题号</th>
                <th>模型</th>
                <th>入口</th>
                <th>先运行</th>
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
                  <td>{p.first === "on" ? "CodeMode" : "直连"}</td>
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
  const model =
    customModel ??
    (connected && service.status?.lg_port
      ? (catalog?.acp_process.default_model ?? "")
      : "gemini-helium@agy");
  const options =
    catalog?.available_models ?? Object.entries(models).map(([modelId, name]) => ({ modelId, name }));
  const requested = params.get("effort") ?? "";
  const [client, setClient] = useState(
    ["app", "split", "both"].includes(params.get("client") ?? "") ? params.get("client")! : "cli",
  );
  const [effort, setEffort] = useState(efforts.includes(requested) ? requested : "high");
  const [mode, setMode] = useState(params.get("mode") === "strict" ? "strict" : "hybrid");
  const [suite, setSuite] = useState(selection);
  const [customPort, setPort] = useState("28721"),
    [limit, setLimit] = useState(params.get("limit") ?? "540"),
    [seed, setSeed] = useState("141");
  const port = service.status?.lg_port?.toString() ?? customPort;
  const codex = chosen.includes("codex");
  const toggle = (id: string) =>
    choose((ids) => (ids.includes(id) ? ids.filter((k) => k !== id) : [...ids, id]));
  const custom = selection.split(",").filter((k) => byId.has(k));
  const ids =
    suite === "quick"
      ? ["r71", "r74", "w72"]
      : suite === "all"
        ? tasks.map((t) => t.id)
        : Object.hasOwn(suites, suite)
          ? tasks.filter((t) => t.suite === suite).map((t) => t.id)
          : categories.includes(suite)
            ? tasks.filter((t) => t.category === suite).map((t) => t.id)
            : custom;
  const modelIds = model.split(",").map((s) => s.trim());
  const count = ids.length * modelIds.length * 2 * (chosen.length + Number(codex && client === "both"));
  const valid =
    chosen.length > 0 &&
    modelIds.length <= 32 &&
    count <= 10000 &&
    ids.length > 0 &&
    new Set(ids).size === ids.length &&
    ["all", "quick", ...Object.keys(suites), ...categories, custom.join(",")].includes(suite) &&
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
          <h1>新建评测</h1>
          <p>
            {service.status?.lg_port
              ? "预览同题排程，确认后通过本机 lg 运行并保存结果。"
              : "生成成对运行命令。预览计划不调用模型。"}
          </p>
        </div>
      </div>
      {params.has("model") && (
        <div className="notice">
          已带入所选记录的题号、模型和运行设置。命令使用本地安装的构建与当前标准题面，请核对提供方路由。
        </div>
      )}
      <section className="card form-card">
        <div className="between">
          <h2>选择 Harness</h2>
          <div className="row">
            <small>可多选 · 已选 {chosen.length} 个</small>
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
            模型 ID（可用逗号分隔）
            <input
              list="model-ids"
              value={model}
              onChange={(e) => edit(e.target.value)}
              placeholder="多个模型用英文逗号分隔"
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
            题组
            <Select
              label="题组"
              value={suite}
              change={setSuite}
              options={[
                ...(custom.length
                  ? [[custom.join(","), "已选 " + custom.length + " 题"] as [string, string]]
                  : []),
                ["quick", "快速复测 · 3 题"],
                ...categories.map((v): [string, string] => [
                  v,
                  v + " · " + tasks.filter((t) => t.category === v).length + " 题",
                ]),
                ...Object.entries(suites).map(([k, v]): [string, string] => [
                  k,
                  v + " · " + tasks.filter((t) => t.suite === k).length + " 题",
                ]),
                ["all", "全部 " + tasks.length + " 题"],
              ]}
            />
          </div>
          {codex && (
            <>
              <div>
                Codex 入口
                <Select
                  label="入口"
                  value={client}
                  change={setClient}
                  options={[
                    ["cli", "CLI"],
                    ["app", "App Server"],
                    ["split", "按语言均分两个入口"],
                    ["both", "CLI 和 App Server 各跑一遍"],
                  ]}
                />
              </div>
              <div>
                Codex 推理档位
                <Select
                  label="推理档位"
                  value={effort}
                  change={setEffort}
                  options={efforts.map((k) => [k, k])}
                />
              </div>
              <div>
                Codex 开启侧
                <Select
                  label="开启侧"
                  value={mode}
                  change={setMode}
                  options={[
                    ["hybrid", "混合模式"],
                    ["strict", "严格模式"],
                  ]}
                />
              </div>
            </>
          )}
          <label>
            单次时限（秒）
            <input
              type="number"
              min="1"
              max="86400"
              value={limit}
              onChange={(e) => setLimit(e.target.value)}
            />
          </label>
          <label>
            排程种子
            <input type="number" min="0" value={seed} onChange={(e) => setSeed(e.target.value)} />
          </label>
          <label>
            独立本地网关端口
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
          {catalog && (
            <>
              lg 当前提供方 {catalog.active_provider}，返回 {options.length} 个模型。{" "}
            </>
          )}
          请使用网关已配置的模型 ID，多个模型用英文逗号分隔。
          {chosen.some((id) => id !== "codex") && "除 Codex 外，使用各 CLI 和模型的默认推理档位。"}
        </p>
        {error && <div className="notice">{error}</div>}
      </section>
      <section className="card form-card">
        <div className="between wrap">
          <h2 className="row">
            <Terminal />
            运行清单
          </h2>
          <small>源码 {base.slice(0, 8)}</small>
        </div>
        {valid ? (
          <>
            <p>
              {ids.length} 道题 · {modelIds.length} 个模型 · {count / 2} 对 · {count}{" "}
              次运行。每次从独立工作区和会话开始。
              {modelIds.length > 1 && "各模型使用同一组任务和入口，可在模型对比页查看能力与费用。"}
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
              key={args}
              service={service}
              matrix={{
                tasks: suite,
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
                    <h3>{i ? "2　执行并独立验收" : "1　预览排程，不调用模型"}</h3>
                    <CopyButton text={command} label="复制命令" />
                  </div>
                  <pre>{command}</pre>
                </div>
              );
            })}
            <p>
              也可在 Liftgate 仓库根目录执行上述命令。先按 bench/README.md 初始化子模块、依赖和独立网关。
              第二步会消耗模型额度，结果保存在配置的存储中，可用 <code>lg-bench report &lt;ID&gt;</code>{" "}
              导出。
            </p>
          </>
        ) : (
          <div className="notice">
            请检查 Harness、模型 ID、题组、时限、端口和种子。每次最多 32 个不同模型、5,000 对。
          </div>
        )}
        <a href="#/methods" className="link">
          查看评测规则 <ArrowUpRight size={14} />
        </a>
      </section>
    </>
  );
}
