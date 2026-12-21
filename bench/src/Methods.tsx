import { useState } from "react";
import {
  ArrowUpRight,
  BookOpen,
  CheckCheck,
  GitCompareArrows,
  Timer,
  type LucideIcon,
} from "lucide-react";
import { base, rubric } from "./data";
import { ModeGuide } from "./Modes";
import { Segments } from "./ui";

function Step({ icon: Icon, title, children }: { icon: LucideIcon; title: string; children: string }) {
  return (
    <section className="card step">
      <h3 className="row">
        <Icon />
        {title}
      </h3>
      <p>{children}</p>
    </section>
  );
}
function Protocol() {
  return (
    <>
      <div className="twins">
        <Step icon={BookOpen} title="只给需求">
          题目说明可观察的行为、兼容边界和交付范围。模型自己决定读哪些文件、如何实现和验证。两侧都看不到独立验收脚本。
        </Step>
        <Step icon={GitCompareArrows} title="同题配对">
          固定模型、档位、客户端、构建、源码和时限，每侧使用独立会话与工作树。按语言和入口交替先后顺序。混合、严格和各客户端的原生模式分别记录。
        </Step>
        <Step icon={Timer} title="分别计时与计量">
          从启动客户端到退出，含模型自主验证，独立验收另计。用量按独立网关账本的新增输入、缓存读写与输出计算。另列扣除缓存读取的用量，两者都无法直接换算成价格。
        </Step>
        <Step icon={CheckCheck} title="干净副本验收">
          只把范围内的生产源码改动带入新的源码副本。独立构建或类型检查后验证六项行为。超时保留耗时和交付现场，失去有效交付资格。
        </Step>
      </div>
      <article className="card prose">
        <h2>模型能力分 · 每题 100 分</h2>
        <p>
          按题目列出的六个行为独立给分。第一项是核心行为，值 {rubric.points[0]} 分。其余五项各{" "}
          {rubric.points[1]} 分，首项未通过也能拿到其他项的分数。比如 R34 通过后五项可得 60 分。
        </p>
        <p>
          按时交付范围内的可构建改动，且至少修复一个起始版本未通过的检查，才累计各项分值。超时、越界、没有交付和构建失败均为
          0 分。实验环境异常不参加均分。完整通过需要 100 分。
        </p>
        <h3>同条件比较</h3>
        <p>
          固定源码、构建、Harness、推理档位、时限、编排模式和并行方式。在所选模型间按题号、实际题面及入口取交集，每个题目与入口组合等权。按计划交替的开关先后顺序不拆组。
          <a href="#/models">打开模型对比</a>
        </p>
        <h3>费用从哪里来</h3>
        <p>
          网关按请求的实际模型和生效单价估算费用，覆盖主请求和辅助请求。历史参考价来自 Liftgate 2026-11-27
          价目表，以评测日生效的单价乘以已入账的新输入、缓存读取、缓存写入和输出
          Token。两种估算都不代表订阅账单。导入者提供的实付金额单独标注。
        </p>
        <p>
          均价包含未得分和部分得分的尝试。用量缺失、单价未知或同一模型的费用来源混杂时，不列整组均价。费用、时间和
          Token 均不改变能力分。
        </p>
      </article>
      <article className="card prose">
        <h2>开关综合分 · 沿用历史配对规则</h2>
        <div className="weights">
          <span>质量 60</span>
          <span>用时 20</span>
          <span>用量 20</span>
        </div>
        <p>
          正常完成、改动合规、构建成功且首项关键行为通过，得 45 分。余下每项 3
          分。任何前提未满足，该侧总分为 0。完整通过要求六项全部满足。
        </p>
        <div className="formula">
          综合分 = 质量分 + 20 × 较短用时 / 本侧用时 + 20 × 较少 Token / 本侧 Token
        </div>
        <p>
          用时和总 Token
          先分别求和，再算相对直连的变化。综合分先逐题计算，再取平均。缺用量的配对只参与交付与用时统计。单侧记录、环境异常与实际模型不一致的样本单列。开启后没有调用
          exec 的样本仍保留。
        </p>
        <h3>什么时候可以推断有稳定收益</h3>
        <p>
          历史主测的预先约定是完整执行计划，均分至少增加 5 分，非平局的双侧精确符号检验 p &lt;
          0.05。质量均分和满分题数均不下降，时间和总 Token 均减少，两个入口分别提分。
        </p>
        <p>
          只复测退化题、重复使用开发题、改变时限或按结果筛选都可能改变结论。页面中的 p
          值只作描述，未校正多批次检验。跨模型、跨版本的分数只在各自配对内解释。
        </p>
      </article>
      <article className="card prose">
        <h2>执行与留存</h2>
        <p>
          用 <code>lg-bench plan</code> 检查顺序，确认后用 <code>lg-bench run</code>{" "}
          调用指定网关。接入自定义客户端时，可用 <code>prepare</code> 生成独立工作区，完成后用{" "}
          <code>verify</code> 另行验收。
        </p>
        <p>
          默认仅保存评测数据和得分。网关路由可在对应的 <code>lg trace</code>{" "}
          查看。显式开启采集后才读取工具与路由明细，单独存储脱敏记录。普通报告不包含这些明细。
        </p>
      </article>
      <article className="card prose">
        <h2>题目来源与复现边界</h2>
        <p>
          固定版本{" "}
          <a
            href={"https://github.com/acking-you/liftgate/tree/" + base}
            target="_blank"
            rel="noreferrer"
          >
            Liftgate {base.slice(0, 8)}
          </a>
          。84 道题还原历史文件或移除指定功能，30
          道题以原始工程为起点。起始版本和参考实现分别核对。题库公开后，后续运行适合做回归对照。
        </p>
        <p>
          题面与独立验证流程参考{" "}
          <a href="https://github.com/datacurve-ai/deep-swe" target="_blank" rel="noreferrer">
            DeepSWE v1.1
          </a>{" "}
          和{" "}
          <a href="https://deepswe.datacurve.ai/run" target="_blank" rel="noreferrer">
            运行指南
          </a>
          。本项目使用本地任务包、六项检查与配对计分。成绩仅适用于 Liftgate Bench。
        </p>
        <p>
          历史编程样本来自 Codex CLI 与桌面版内置 App Server。入口通过标准输入输出驱动。旧版 Antigravity
          评测显式启用了客户端工作区。Grok 使用官方
          ACP。旧版部分题面附有仓库约定，复跑采用当前题库的简短需求。批次日期按 UTC 记录。
        </p>
      </article>
    </>
  );
}
function Diagnostics() {
  return (
    <>
      <article className="card prose">
        <h2>首改前到底查了多少次</h2>
        <p>
          Grok 4.6 与 Codex App Server 在 W72
          图片探针上，两侧都通过了六项验收。把同一轮并发请求、一次调用包含的多条查询、真实模型往返分开计数，才能解释为什么工具批次减少后仍可能更慢。
        </p>
        <table className="metrics">
          <thead>
            <tr>
              <th>首次编辑前</th>
              <th>直连</th>
              <th>CodeMode</th>
            </tr>
          </thead>
          <tbody>
            {[
              ["成功的查看调用", 21, 19],
              ["发出这些调用的模型轮次", 8, 18],
              ["额外整批拒绝", 0, 1],
              ["查询管道数", 46, 41],
              ["返回字节", 146199, 120649],
            ].map(([k, a, b]) => (
              <tr key={k}>
                <td>{k}</td>
                <td>{a}</td>
                <td>{b}</td>
              </tr>
            ))}
          </tbody>
        </table>
        <p>
          查询按外层 shell 分隔符拆分，剔除 echo
          和被拒批次。两边都没有触发网关截断。统计只描述下发的工作量，条件分支可能跳过部分命令。
        </p>
        <a className="link" href="#/tasks/w72">
          查看 W72 的全部复测 <ArrowUpRight size={14} />
        </a>
      </article>
      <article className="card prose">
        <h2>固定输入回放</h2>
        <p>
          冻结工具参数、输出和次序，只替换待评版本。分别比较传输字节数、模型可见预览、溢出引用的回读与错误定位。对已被客户端截断的内容保留缺失标记。先验证返回内容可复原，再报告节省量。
        </p>
        <h3>可以复用的回放场景</h3>
        <ul>
          <li>48 项并行查看，核对首尾、行号和跨单元回读。</li>
          <li>
            同一处改动分开执行、按阶段合并、通过 exec 合并。核对最终文件、退出码和失败后的停机位置。
          </li>
          <li>补丁第二段故意失配，检查错误是否能指向准确段落，以及附带命令是否被跳过。</li>
        </ul>
        <p>
          一次固定回放的 99 个调用中，可见预览从 512,533 字节减至 468,057
          字节。它反映传输变化。模型实际会调用哪些工具，仍需用自主编程任务单独观测。
        </p>
      </article>
    </>
  );
}
function OtherMethods() {
  return (
    <>
      <article className="card prose">
        <h2>浏览器 BU 与原生应用 CU</h2>
        <p>
          在独立本地测试窗口生成随机场次，只告诉模型要登记的场次与需要返回的回执。以服务端实际提交、截图调用、回读图中六位数字三者吻合为通过。保留连接失败与窗口丢失。模拟协议回放和真实交互分开记录。
        </p>
        <table className="metrics">
          <thead>
            <tr>
              <th>Helium high 构建</th>
              <th>BU 通过 / 尝试</th>
              <th>CU 通过 / 尝试</th>
            </tr>
          </thead>
          <tbody>
            {[
              ["unified", "4 / 4", "4 / 4"],
              ["hybrid", "3 / 3", "3 / 3"],
              ["roles", "3 / 3", "0 / 1"],
              ["span", "3 / 3", "3 / 3"],
            ].map(([k, a, b]) => (
              <tr key={k}>
                <td>{k}</td>
                <td>{a}</td>
                <td>{b}</td>
              </tr>
            ))}
          </tbody>
        </table>
        <p>
          roles
          的一次原生任务未找到窗口，也没有提交记录。这些重复验收用于定位兼容性问题，不推断整体成功率。
        </p>
      </article>
      <article className="card prose">
        <h2>实片质检、创作与盲评</h2>
        <p>
          将时间轴拆成不重叠的等长片段，冻结输入及标准答案。质检分别评估答案正确性和交付格式。创作任务随机匿名为
          A / B，先核验可渲染性、可重复性和视觉效果，再解盲查看时间与用量。
        </p>
        <div className="scroll">
          <table className="metrics">
            <thead>
              <tr>
                <th>场景</th>
                <th>对数</th>
                <th>直连 → 开启</th>
                <th>用时</th>
                <th>Token</th>
              </tr>
            </thead>
            <tbody>
              {[
                ["实片质检复测", 24, "84.07 → 98.11", "−28.7%", "−31.0%"],
                ["镜头创作", 12, "87.48 → 82.92", "−2.3%", "+10.5%"],
                ["精修复测", 12, "82.70 → 80.09", "−12.8%", "−16.6%"],
                ["索引编程首轮", 12, "89.32 → 89.03", "+33.7%", "+26.3%"],
              ].map((row) => (
                <tr key={row[0]}>
                  {row.map((x, i) => (
                    <td key={i}>{x}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <p>
          历史创作由单名评委盲评，主观差异需单独说明。这里仅保留方法和汇总，不含私有媒体。表内结果不参与编程对照计分。
        </p>
      </article>
    </>
  );
}
export function Methods() {
  const [tab, setTab] = useState<"protocol" | "modes" | "diagnostics" | "other">("protocol");
  return (
    <>
      <div className="page-title">
        <div>
          <h1>评测方法</h1>
          <p>先约定怎样算完成，再比较完成任务所需的时间和用量。</p>
        </div>
      </div>
      <Segments
        label="评测方法"
        value={tab}
        change={setTab}
        labels={{
          protocol: "编程对照",
          modes: "模式说明",
          diagnostics: "调用分析与回放",
          other: "界面与媒体任务",
        }}
      />
      {tab === "protocol" ? (
        <Protocol />
      ) : tab === "modes" ? (
        <article className="card prose stack">
          <ModeGuide />
        </article>
      ) : tab === "other" ? (
        <OtherMethods />
      ) : (
        <Diagnostics />
      )}
    </>
  );
}
