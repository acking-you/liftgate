import { tr } from "./i18n";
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
      fail(e instanceof Error ? e.message : tr("无法连接存储。", "Could not connect to storage."));
    } finally {
      busy("");
    }
  }
  const invalid = clickhouse && (!endpoint.trim() || !name.trim() || !user.trim());
  return (
    <div className="stack db-editor" onChange={changed}>
      <div>
        <h3>{tr("选择存储后端", "Storage backend")}</h3>
        <p>
          {tr(
            "保存后立即切换，后续评测和查询使用新位置。原有运行记录留在原处。",
            "Saving switches future runs and queries to the new backend. Existing runs stay in their original location.",
          )}
        </p>
      </div>
      <fieldset disabled={!!working}>
        <div className="db-choice">
          <button aria-pressed={!clickhouse} onClick={() => switchTo("local")}>
            <Folder size={18} />
            {tr("本地目录")}
          </button>
          <button aria-pressed={clickhouse} onClick={() => switchTo("clickhouse")}>
            <Database size={18} />
            ClickHouse
          </button>
        </div>
        {clickhouse ? (
          <>
            <label>
              {tr("HTTP 接口地址", "HTTP endpoint")}
              <input
                type="url"
                value={endpoint}
                spellCheck={false}
                onChange={(e) => url(e.target.value)}
              />
            </label>
            <small>
              {tr(
                "本机支持 HTTP，远程使用 HTTPS。请勿把用户名或密码写在地址里。",
                "Use HTTP locally and HTTPS remotely. Keep credentials out of the URL.",
              )}
            </small>
            <div className="db-choice">
              <label>
                {tr("数据库", "Database")}
                <input value={name} onChange={(e) => database(e.target.value)} />
              </label>
              <label>
                {tr("用户名", "Username")}
                <input autoComplete="off" value={user} onChange={(e) => username(e.target.value)} />
              </label>
            </div>
            <label>
              {tr("密码", "Password")}
              <input
                key={JSON.stringify([endpoint, name, user])}
                ref={password}
                type="password"
                autoComplete="new-password"
                disabled={!!keep && clear}
                placeholder={
                  keep
                    ? tr("已配置，留空沿用当前密码", "Leave blank to keep the saved password")
                    : tr("无密码时可留空", "Optional if no password is required")
                }
              />
            </label>
            {keep && (
              <label className="row">
                <input type="checkbox" checked={clear} onChange={(e) => remove(e.target.checked)} />
                {tr("清除已保存密码", "Clear saved password")}
              </label>
            )}
            <small>
              {tr(
                "数据库需已存在。测试只查询连接，保存会创建所需表和视图。新密码将以明文保存在本机 Bench 的用户私有设置文件中，不会在页面中回显。",
                "The database must exist. Testing only queries the connection. Saving creates tables and views and stores the password in plain text in a local user-only Bench settings file. The UI never displays it again.",
              )}
            </small>
          </>
        ) : (
          <>
            <label>
              {tr("数据目录", "Data directory")}
              <input value={dir} placeholder="data" onChange={(e) => directory(e.target.value)} />
            </label>
            <small>
              {tr(
                "可填写绝对路径，或相对 Bench 状态目录的路径。留空使用默认的 data 目录。",
                "Use an absolute path or a path relative to the Bench state directory. Leave blank for the default data directory.",
              )}
            </small>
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
            {tr("采集与读取 Trace", "Capture and read traces")}
          </label>
          <p>
            {saved.trace_locked
              ? tr(
                  "服务启动参数已固定本次运行的 Trace 设置。",
                  "Startup flags control trace settings for this session.",
                )
              : clickhouse && !capture
                ? tr(
                    "建议在专用数据库启用，便于按工具和路由排查问题。默认关闭。",
                    "Recommended with a dedicated database for tool and route analysis. Off by default.",
                  )
                : tr(
                    "启用后保存脱敏路由步骤、工具名、耗时和字节数。关闭后仍可在 lg 中查阅。",
                    "Saves redacted routes, tool names, timing and byte counts. You can still use lg when capture is off.",
                  )}
          </p>
        </div>
      </fieldset>
      {active && (
        <div className="notice">
          {tr(
            "已有评测在运行。完成后可切换存储。",
            "Wait until the active evaluation finishes before switching storage.",
          )}
        </div>
      )}
      {error && (
        <div role="alert" className="notice">
          {error}
        </div>
      )}
      {ok && (
        <div className="row good" role="status">
          <CircleCheck size={16} />
          {tr(
            "测试通过，当前连接尚未切换。",
            "Connection test passed. The current connection is unchanged.",
          )}
        </div>
      )}
      <div className="between wrap">
        <button className="btn" onClick={() => void act("test")} disabled={!!working || invalid}>
          <Plug />
          {working === "test" ? tr("正在测试", "Testing") : tr("测试连接", "Test connection")}
        </button>
        <button
          className="btn primary"
          onClick={() => void act("save")}
          disabled={!!working || active || invalid}
        >
          {working === "save" ? tr("正在连接", "Connecting") : tr("保存并应用", "Save and apply")}
        </button>
      </div>
      <div className="between wrap">
        <button className="link" disabled={!!working || active} onClick={() => void act("reload")}>
          {tr("重新加载已保存的连接", "Reload saved connection")}
        </button>
        {saved.overridden && (
          <button className="link" disabled={!!working || active} onClick={() => void act("reset")}>
            {confirm
              ? tr("确认恢复原配置", "Confirm reset")
              : tr("恢复原配置", "Reset to startup settings")}
          </button>
        )}
      </div>
      {confirm && (
        <small>
          {tr(
            "清除网页保存的连接和密码，恢复启动时的配置。各库评测数据保留。",
            "Clear the connection and password saved in this UI. Evaluation data remains in each backend.",
          )}
        </small>
      )}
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
        if (!ac.signal.aborted)
          fail(
            e instanceof Error ? e.message : tr("无法读取连接设置", "Cannot load connection settings"),
          );
      });
    return () => ac.abort();
  }, []);
  return (
    <Sheet title={tr("存储设置")} close={close}>
      {saved ? (
        <Editor saved={saved} active={!!service.status?.active} done={done} />
      ) : error ? (
        <div role="alert" className="notice">
          {error}
        </div>
      ) : (
        <p>{tr("正在读取连接设置…", "Loading connection settings…")}</p>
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
          {tr("设置已生效", "Settings applied")}
        </small>
      )}
      <button className="btn" onClick={() => open(true)}>
        <Settings2 />
        {tr("存储设置")}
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
