import { useEffect, useRef, useState } from "react";
import { CircleCheck, Database, Folder, Plug, Settings2 } from "lucide-react";
import { request, type Service } from "./service";
import { Sheet } from "./ui";

type Target =
  | { backend: "local"; directory: string | null }
  | { backend: "clickhouse"; url: string; database: string | null; user: string | null };
type View = {
  revision: string;
  storage: Target;
  overridden: boolean;
  has_password: boolean;
  trace_locked: boolean;
  capture_traces: boolean;
};

function Editor({ saved, active, done }: { saved: View; active: boolean; done: (v: View) => void }) {
  const current = saved.storage;
  const local = current.backend === "local" ? current : null;
  const db = current.backend === "clickhouse" ? current : null;
  const [backend, choose] = useState(current.backend);
  const [dir, directory] = useState(local?.directory ?? "");
  const [endpoint, url] = useState(db?.url ?? "http://127.0.0.1:8123");
  const [name, database] = useState(db?.database ?? "default");
  const [user, username] = useState(db?.user ?? "default");
  const [capture, trace] = useState(saved.capture_traces);
  const [clear, remove] = useState(false);
  const password = useRef<HTMLInputElement>(null);
  const [working, busy] = useState("");
  const [ok, tested] = useState(false);
  const [error, fail] = useState("");
  const [confirm, reset] = useState(false);
  const clickhouse = backend === "clickhouse";
  const same =
    db &&
    db.url === endpoint.trim() &&
    (db.database ?? "default") === name.trim() &&
    (db.user ?? "default") === user.trim();
  const keep = same && saved.has_password;
  function changed() {
    fail("");
    tested(false);
    reset(false);
  }
  function switchTo(id: Target["backend"]) {
    if (id === backend) return;
    changed();
    choose(id);
    remove(false);
    trace(saved.trace_locked || id === current.backend ? saved.capture_traces : false);
  }
  async function act(action: "test" | "save" | "reset" | "reload") {
    if (action === "reset" && !confirm) {
      reset(true);
      return;
    }
    busy(action);
    changed();
    const storage: Target = clickhouse
      ? same
        ? db
        : { backend: "clickhouse", url: endpoint.trim(), database: name.trim(), user: user.trim() }
      : { backend: "local", directory: dir.trim() || null };
    const body = {
      storage,
      revision: saved.revision,
      ...(!saved.trace_locked ? { capture_traces: capture } : {}),
      ...(clickhouse ? { password: keep && clear ? "" : password.current?.value || undefined } : {}),
    };
    try {
      if (action === "test") {
        await request("/storage/test", body);
        tested(true);
      } else {
        const next = await request<View>(
          action === "save" ? "/storage" : "/storage/" + action,
          action === "save" ? body : action === "reset" ? { revision: saved.revision } : {},
        );
        done(next);
      }
    } catch (e) {
      fail(e instanceof Error ? e.message : "无法连接存储。");
    } finally {
      busy("");
    }
  }
  const invalid = clickhouse && (!endpoint.trim() || !name.trim() || !user.trim());
  return (
    <div className="stack db-editor" onChange={changed}>
      <div>
        <h3>选择存储后端</h3>
        <p>保存后立即切换，后续评测和查询使用新位置。原有运行记录留在原处。</p>
      </div>
      <fieldset disabled={!!working}>
        <div className="db-choice">
          <button aria-pressed={!clickhouse} onClick={() => switchTo("local")}>
            <Folder size={18} />
            本地目录
          </button>
          <button aria-pressed={clickhouse} onClick={() => switchTo("clickhouse")}>
            <Database size={18} />
            ClickHouse
          </button>
        </div>
        {clickhouse ? (
          <>
            <label>
              HTTP 接口地址
              <input
                type="url"
                value={endpoint}
                spellCheck={false}
                onChange={(e) => url(e.target.value)}
              />
            </label>
            <small>本机支持 HTTP，远程使用 HTTPS。请勿把用户名或密码写在地址里。</small>
            <div className="db-choice">
              <label>
                数据库
                <input value={name} onChange={(e) => database(e.target.value)} />
              </label>
              <label>
                用户名
                <input autoComplete="off" value={user} onChange={(e) => username(e.target.value)} />
              </label>
            </div>
            <label>
              密码
              <input
                key={JSON.stringify([endpoint, name, user])}
                ref={password}
                type="password"
                autoComplete="new-password"
                disabled={!!keep && clear}
                placeholder={keep ? "已配置，留空沿用当前密码" : "无密码时可留空"}
              />
            </label>
            {keep && (
              <label className="row">
                <input type="checkbox" checked={clear} onChange={(e) => remove(e.target.checked)} />
                清除已保存密码
              </label>
            )}
            <small>
              数据库需已存在。测试只查询连接，保存会创建所需表和视图。新密码将以明文保存在本机 Bench
              的用户私有设置文件中，不会在页面中回显。
            </small>
          </>
        ) : (
          <>
            <label>
              数据目录
              <input value={dir} placeholder="data" onChange={(e) => directory(e.target.value)} />
            </label>
            <small>可填写绝对路径，或相对 Bench 状态目录的路径。留空使用默认的 data 目录。</small>
          </>
        )}
        <div className="well">
          <label className="row">
            <input
              type="checkbox"
              checked={capture}
              disabled={saved.trace_locked}
              onChange={(e) => trace(e.target.checked)}
            />
            采集与读取 Trace
          </label>
          <p>
            {saved.trace_locked
              ? "服务启动参数已固定本次运行的 Trace 设置。"
              : clickhouse && !capture
                ? "建议在专用数据库启用，便于按工具和路由排查问题。默认关闭。"
                : "启用后保存脱敏路由步骤、工具名、耗时和字节数。关闭后仍可在 lg 中查阅。"}
          </p>
        </div>
      </fieldset>
      {active && <div className="notice">已有评测在运行。完成后可切换存储。</div>}
      {error && (
        <div role="alert" className="notice">
          {error}
        </div>
      )}
      {ok && (
        <div className="row good" role="status">
          <CircleCheck size={16} />
          测试通过，当前连接尚未切换。
        </div>
      )}
      <div className="between wrap">
        <button className="btn" onClick={() => void act("test")} disabled={!!working || invalid}>
          <Plug />
          {working === "test" ? "正在测试" : "测试连接"}
        </button>
        <button
          className="btn primary"
          onClick={() => void act("save")}
          disabled={!!working || active || invalid}
        >
          {working === "save" ? "正在连接" : "保存并应用"}
        </button>
      </div>
      <div className="between wrap">
        <button className="link" disabled={!!working || active} onClick={() => void act("reload")}>
          重新加载已保存的连接
        </button>
        {saved.overridden && (
          <button className="link" disabled={!!working || active} onClick={() => void act("reset")}>
            {confirm ? "确认恢复原配置" : "恢复原配置"}
          </button>
        )}
      </div>
      {confirm && <small>清除网页保存的连接和密码，恢复启动时的配置。各库评测数据保留。</small>}
    </div>
  );
}

function StoragePanel({
  service,
  close,
  done,
}: {
  service: Service;
  close: () => void;
  done: (next: View) => void;
}) {
  const [saved, set] = useState<View>();
  const [error, fail] = useState("");
  useEffect(() => {
    const ac = new AbortController();
    void request<View>("/storage", undefined, ac.signal)
      .then((v) => {
        if (!ac.signal.aborted) set(v);
      })
      .catch((e) => {
        if (!ac.signal.aborted) fail(e instanceof Error ? e.message : "无法读取连接设置");
      });
    return () => ac.abort();
  }, []);
  return (
    <Sheet title="存储设置" close={close}>
      {saved ? (
        <Editor saved={saved} active={!!service.status?.active} done={done} />
      ) : error ? (
        <div role="alert" className="notice">
          {error}
        </div>
      ) : (
        <p>正在读取连接设置…</p>
      )}
    </Sheet>
  );
}

export function StorageButton({ service }: { service: Service }) {
  const [show, open] = useState(false);
  const [updated, set] = useState("");
  return (
    <>
      {updated && updated === service.status?.storage_revision && (
        <small className="good" role="status">
          设置已生效
        </small>
      )}
      <button className="btn" onClick={() => open(true)}>
        <Settings2 />
        存储设置
      </button>
      {show && (
        <StoragePanel
          service={service}
          close={() => open(false)}
          done={(v) => {
            open(false);
            set(v.revision);
            service.switched();
          }}
        />
      )}
    </>
  );
}
