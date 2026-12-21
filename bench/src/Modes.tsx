import { tr } from "./i18n";
import { useState } from "react";
import { CircleHelp } from "lucide-react";
import { harnesses, modes, type Cohort } from "./data";
import { Mark, Pill, Sheet } from "./ui";

export function ModeGuide({ active }: { active?: Cohort["mode"] }) {
  return (
    <>
      <div>
        <h3>{tr("一次配对，两种工具调用方式", "One pair, two ways to call tools")}</h3>
        <p>
          {tr(
            "直连是关闭侧。开启侧可以用代码把多个工具串起来，只把所需结果带回对话。两侧使用相同需求，各自从干净的工作区开始。",
            "With CodeMode off, the model calls tools directly. With it on, the model can chain tools in code and return just the results it needs. Each side gets the same task and a fresh workspace.",
          )}
        </p>
      </div>
      <div className="mode-list">
        {Object.entries(modes).map(([id, m]) => (
          <section key={id} data-current={id === active}>
            <div className="between wrap">
              <h3>
                {m.name} {active === id && <Pill>{tr("当前开启侧", "Active mode")}</Pill>}
              </h3>
              <code>{m.flag}</code>
            </div>
            <small>{m.applies}</small>
            <p>{m.description}</p>
          </section>
        ))}
      </div>
      <div>
        <h3>{tr("各客户端提供什么", "Tools by client")}</h3>
        <div className="mode-clients">
          {harnesses.map((h) => (
            <div key={h.id}>
              <span className="row">
                <Mark id={h.id} size={16} />
                {h.name}
              </span>
              <span>{h.enabled}</span>
            </div>
          ))}
        </div>
      </div>
      <p>
        {tr(
          "CLI 与 App Server 是入口，low、high 等表示推理档位。网关核对实际注册的工具，混合模式下没有调用 exec 也会计入结果。Trace 只控制调用记录的采集与读取。",
          "CLI and App Server are entry points. Low and high refer to reasoning effort. The gateway verifies registered tools. Hybrid trials count even when the model never calls exec. Trace settings only affect collection and access.",
        )}
      </p>
    </>
  );
}
export function ModeHelp({ active }: { active?: Cohort["mode"] }) {
  const [open, show] = useState(false);
  return (
    <>
      <button className="link mode-help" onClick={() => show(true)}>
        <CircleHelp size={14} />
        {tr("模式说明")}
      </button>
      {open && (
        <Sheet title={tr("模式说明")} close={() => show(false)}>
          <ModeGuide active={active} />
        </Sheet>
      )}
    </>
  );
}
