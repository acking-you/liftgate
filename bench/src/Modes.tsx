import { useState } from "react";
import { CircleHelp } from "lucide-react";
import { harnesses, modes, type Cohort } from "./data";
import { Mark, Pill, Sheet } from "./ui";

export function ModeGuide({ active }: { active?: Cohort["mode"] }) {
  return (
    <>
      <div>
        <h3>一次配对，两种工具调用方式</h3>
        <p>
          直连是关闭侧。开启侧可以用代码把多个工具串起来，只把所需结果带回对话。两侧使用相同需求，各自从干净的工作区开始。
        </p>
      </div>
      <div className="mode-list">
        {Object.entries(modes).map(([id, m]) => (
          <section key={id} data-current={id === active}>
            <div className="between wrap">
              <h3>
                {m.name} {active === id && <Pill>当前开启侧</Pill>}
              </h3>
              <code>{m.flag}</code>
            </div>
            <small>{m.applies}</small>
            <p>{m.description}</p>
          </section>
        ))}
      </div>
      <div>
        <h3>各客户端提供什么</h3>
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
        CLI 与 App Server 是入口，low、high 等表示推理档位。网关核对实际注册的工具，混合模式下没有调用
        exec 也会计入结果。Trace 只控制调用记录的采集与读取。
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
        模式说明
      </button>
      {open && (
        <Sheet title="模式说明" close={() => show(false)}>
          <ModeGuide active={active} />
        </Sheet>
      )}
    </>
  );
}
