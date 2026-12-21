import { tr } from "./i18n";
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
        <Step icon={BookOpen} title={tr("只给需求", "Requirements only")}>
          {tr(
            "题目说明可观察的行为、兼容边界和交付范围。模型自己决定读哪些文件、如何实现和验证。两侧都看不到独立验收脚本。",
            "Prompts describe observable behavior, compatibility and scope. Each model decides what to read, change and verify. Both run without access to the independent checks.",
          )}
        </Step>
        <Step icon={GitCompareArrows} title={tr("同题配对")}>
          {tr(
            "固定模型、档位、客户端、构建、源码和时限，每侧使用独立会话与工作树。按语言和入口交替先后顺序。混合、严格和各客户端的原生模式分别记录。",
            "Fix the model, effort, client, build, source and timeout. Give each side a fresh session and worktree. Alternate order within language and client. Record hybrid, strict and native modes separately.",
          )}
        </Step>
        <Step icon={Timer} title={tr("分别计时与计量", "Measure time and usage separately")}>
          {tr(
            "从启动客户端到退出，含模型自主验证，独立验收另计。用量按独立网关账本的新增输入、缓存读写与输出计算。另列扣除缓存读取的用量，两者都无法直接换算成价格。",
            "Time the client from launch to exit, including its own checks. Time independent verification separately. The gateway ledger records fresh input, cache reads and writes, and output. We also show totals without cache reads. Neither total determines cost on its own.",
          )}
        </Step>
        <Step icon={CheckCheck} title={tr("干净副本验收", "Verify in a clean copy")}>
          {tr(
            "只把范围内的生产源码改动带入新的源码副本。独立构建或类型检查后验证六项行为。超时保留耗时和交付现场，失去有效交付资格。",
            "Apply only in-scope production edits to a fresh copy. Build or type-check it, then run six checks. Timeouts retain timing and change records but cannot qualify as deliveries.",
          )}
        </Step>
      </div>
      <article className="card prose">
        <h2>{tr("模型能力分 · 每题 100 分", "Capability · 100 points per task")}</h2>
        <p>
          {tr(
            "按题目列出的六个行为独立给分。第一项是核心行为，值",
            "Score each behavior separately. The first tests core behavior for",
          )}{" "}
          {rubric.points[0]} {tr("分。其余五项各", "points. Each of the other five is worth")}{" "}
          {rubric.points[1]}{" "}
          {tr(
            "分，首项未通过也能拿到其他项的分数。比如 R34 通过后五项可得 60 分。",
            "points even if the first fails. For example, passing the last five on R34 earns 60.",
          )}
        </p>
        <p>
          {tr(
            "按时交付范围内的可构建改动，且至少修复一个起始版本未通过的检查，才累计各项分值。超时、越界、没有交付和构建失败均为 0 分。实验环境异常不参加均分。完整通过需要 100 分。",
            "To earn points, deliver a buildable, in-scope change on time and fix at least one baseline failure. Timeouts, out-of-scope changes, missing work and build failures score zero. Exclude environment errors from averages. A full pass earns 100.",
          )}
        </p>
        <h3>{tr("同条件比较", "Matching conditions")}</h3>
        <p>
          {tr(
            "固定源码、构建、Harness、推理档位、时限、编排模式和并行方式。在所选模型间按题号、实际题面及入口取交集，每个题目与入口组合等权。按计划交替的开关先后顺序不拆组。",
            "Hold source, build, harness, effort, timeout, mode and concurrency fixed. Match task ID, exact prompt and client across models. Weight each task and client equally. Alternating trial order stays in the same group.",
          )}
          <a href="#/models">{tr("打开模型对比", "Compare models")}</a>
        </p>
        <h3>{tr("费用从哪里来", "How costs are calculated")}</h3>
        <p>
          {tr(
            "网关按请求的实际模型和生效单价估算费用，覆盖主请求和辅助请求。历史参考价来自 Liftgate 2026-11-27 价目表，以评测日生效的单价乘以已入账的新输入、缓存读取、缓存写入和输出 Token。两种估算都不代表订阅账单。导入者提供的实付金额单独标注。",
            "The gateway prices primary and auxiliary requests using the resolved model and applicable rates. Historical estimates apply the evaluation date’s rates from the Liftgate 2026-11-27 price list to fresh input, cache reads, cache writes and output. Subscription charges can differ. Imported actual costs are labeled separately.",
          )}
        </p>
        <p>
          {tr(
            "均价包含未得分和部分得分的尝试。用量缺失、单价未知或同一模型的费用来源混杂时，不列整组均价。费用、时间和 Token 均不改变能力分。",
            "Mean cost includes zero and partial scores. Omit it for missing usage, unknown rates or mixed sources within a model. Cost, time and tokens have no effect on capability.",
          )}
        </p>
      </article>
      <article className="card prose">
        <h2>{tr("开关综合分 · 沿用历史配对规则", "Combined score · historical paired rules")}</h2>
        <div className="weights">
          <span>{tr("质量 60", "Quality 60")}</span>
          <span>{tr("用时 20", "Time 20")}</span>
          <span>{tr("用量 20", "Tokens 20")}</span>
        </div>
        <p>
          {tr(
            "正常完成、改动合规、构建成功且首项关键行为通过，得 45 分。余下每项 3 分。任何前提未满足，该侧总分为 0。完整通过要求六项全部满足。",
            "A completed, in-scope change that builds and passes the core check earns 45 points. Each additional check earns 3. Missing any prerequisite gives that side zero overall. A full pass requires all six checks.",
          )}
        </p>
        <div className="formula">
          {tr(
            "综合分 = 质量分 + 20 × 较短用时 / 本侧用时 + 20 × 较少 Token / 本侧 Token",
            "Combined score = quality + 20 × faster time / trial time + 20 × fewer tokens / trial tokens",
          )}
        </div>
        <p>
          {tr(
            "用时和总 Token 先分别求和，再算相对直连的变化。综合分先逐题计算，再取平均。缺用量的配对只参与交付与用时统计。单侧记录、环境异常与实际模型不一致的样本单列。开启后没有调用 exec 的样本仍保留。",
            "Sum time and tokens before calculating changes relative to direct tools. Compute scores per task before averaging. Pairs missing usage count only toward delivery and time. Unpaired trials, environment failures and model mismatches are shown separately. CodeMode trials count even without exec calls.",
          )}
        </p>
        <h3>{tr("什么时候可以推断有稳定收益", "When does the evidence support a consistent gain?")}</h3>
        <p>
          {tr(
            "历史主测的预先约定是完整执行计划，均分至少增加 5 分，非平局的双侧精确符号检验 p &lt; 0.05。质量均分和满分题数均不下降，时间和总 Token 均减少，两个入口分别提分。",
            "The original study required the full schedule, a mean gain of at least 5 points and a two-sided exact sign test with p < 0.05 excluding ties. Mean quality and full passes had to hold steady or improve, time and total tokens had to fall and both clients had to gain points.",
          )}
        </p>
        <p>
          {tr(
            "只复测退化题、重复使用开发题、改变时限或按结果筛选都可能改变结论。页面中的 p 值只作描述，未校正多批次检验。跨模型、跨版本的分数只在各自配对内解释。",
            "Retesting only regressions, reusing development tasks, changing timeouts or selecting results can bias conclusions. Displayed p-values are descriptive and unadjusted for multiple testing. Interpret model and version comparisons within each pair.",
          )}
        </p>
      </article>
      <article className="card prose">
        <h2>{tr("执行与留存", "Execution and retention")}</h2>
        <p>
          {tr("用", "Use")} <code>lg-bench plan</code>{" "}
          {tr("检查顺序，确认后用", "to inspect trial order. Then run")} <code>lg-bench run</code>{" "}
          {tr(
            "调用指定网关。接入自定义客户端时，可用",
            "against a dedicated gateway. For custom clients, use",
          )}{" "}
          <code>prepare</code> {tr("生成独立工作区，完成后用", "to create a workspace and")}{" "}
          <code>verify</code> {tr("另行验收。", "to verify separately.")}
        </p>
        <p>
          {tr(
            "默认仅保存评测数据和得分。网关路由可在对应的",
            "By default, only results and scores are saved. Inspect routes in the corresponding",
          )}{" "}
          <code>lg trace</code>{" "}
          {tr(
            "查看。显式开启采集后才读取工具与路由明细，单独存储脱敏记录。普通报告不包含这些明细。",
            "instance. Opt in to capture redacted tool and routing records separately. Standard reports exclude these details.",
          )}
        </p>
      </article>
      <article className="card prose">
        <h2>{tr("题目来源与复现边界", "Sources and reproducibility")}</h2>
        <p>
          {tr("固定版本", "Pinned revision")}{" "}
          <a
            href={"https://github.com/acking-you/liftgate/tree/" + base}
            target="_blank"
            rel="noreferrer"
          >
            Liftgate {base.slice(0, 8)}
          </a>
          {tr(
            "。84 道题还原历史文件或移除指定功能，30 道题以原始工程为起点。起始版本和参考实现分别核对。题库公开后，后续运行适合做回归对照。",
            ". Of 114 tasks, 84 restore earlier files or remove features. The other 30 start from the unmodified checkout. Baselines and reference solutions are checked separately. Public tasks are suitable for regression testing.",
          )}
        </p>
        <p>
          {tr("题面与独立验证流程参考", "Prompts and independent checks draw on")}{" "}
          <a href="https://github.com/datacurve-ai/deep-swe" target="_blank" rel="noreferrer">
            DeepSWE v1.1
          </a>{" "}
          {tr("和", "and the")}{" "}
          <a href="https://deepswe.datacurve.ai/run" target="_blank" rel="noreferrer">
            {tr("运行指南", "run guide")}
          </a>
          {tr(
            "。本项目使用本地任务包、六项检查与配对计分。成绩仅适用于 Liftgate Bench。",
            ". Liftgate Bench uses local task packs, six checks and paired scoring. Results apply only to this benchmark.",
          )}
        </p>
        <p>
          {tr(
            "历史编程样本来自 Codex CLI 与桌面版内置 App Server。入口通过标准输入输出驱动。旧版 Antigravity 评测显式启用了客户端工作区。Grok 使用官方 ACP。旧版部分题面附有仓库约定，复跑采用当前题库的简短需求。批次日期按 UTC 记录。",
            "Historical trials used Codex CLI and the desktop App Server over standard I/O. Older Antigravity trials explicitly enabled client workspaces. Grok used the official ACP. Some early prompts included repository conventions. Reruns use the current short prompts. Batch dates use UTC.",
          )}
        </p>
      </article>
    </>
  );
}
function Evidence({ columns, rows }: { columns: string[]; rows: (string | number)[][] }) {
  return (
    <table className="metrics">
      <thead>
        <tr>
          {columns.map((label) => (
            <th key={label}>{label}</th>
          ))}
        </tr>
      </thead>
      <tbody>
        {rows.map((row) => (
          <tr key={row[0]}>
            {row.map((value, i) => (
              <td key={i}>{value}</td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function Diagnostics() {
  return (
    <>
      <article className="card prose">
        <h2>{tr("首改前到底查了多少次", "How much inspection happened before the first edit?")}</h2>
        <p>
          {tr(
            "Grok 4.6 与 Codex App Server 在 W72 图片探针上，两侧都通过了六项验收。把同一轮并发请求、一次调用包含的多条查询、真实模型往返分开计数，才能解释为什么工具批次减少后仍可能更慢。",
            "On W72, the image probe task, Grok 4.6 passed all six checks with Codex App Server in both modes. Count concurrent requests, queries within a call and model turns separately. Fewer tool batches can still take longer.",
          )}
        </p>
        <Evidence
          columns={[tr("首次编辑前", "Before the first edit"), tr("直连"), "CodeMode"]}
          rows={[
            [tr("成功的查看调用", "Successful inspection calls"), 21, 19],
            [tr("发出这些调用的模型轮次", "Model turns issuing those calls"), 8, 18],
            [tr("额外整批拒绝", "Additional rejected batches"), 0, 1],
            [tr("查询管道数", "Query pipelines"), 46, 41],
            [tr("返回字节"), 146199, 120649],
          ]}
        />
        <p>
          {tr(
            "查询按外层 shell 分隔符拆分，剔除 echo 和被拒批次。两边都没有触发网关截断。统计只描述下发的工作量，条件分支可能跳过部分命令。",
            "Queries are split on top-level shell separators, excluding echo and rejected batches. Neither side triggered gateway truncation. These counts capture submitted work. Conditional branches may skip commands.",
          )}
        </p>
        <a className="link" href="#/tasks/w72">
          {tr("查看 W72 的全部复测", "View all W72 trials")} <ArrowUpRight size={14} />
        </a>
      </article>
      <article className="card prose">
        <h2>{tr("固定输入回放", "Fixed-input replay")}</h2>
        <p>
          {tr(
            "冻结工具参数、输出和次序，只替换待评版本。分别比较传输字节数、模型可见预览、溢出引用的回读与错误定位。对已被客户端截断的内容保留缺失标记。先验证返回内容可复原，再报告节省量。",
            "Freeze tool arguments, outputs and order. Change only the build. Compare bytes transferred, previews, overflow retrieval and error locations. Mark content already truncated by the client. Verify reconstruction before reporting savings.",
          )}
        </p>
        <h3>{tr("可以复用的回放场景", "Replay scenarios")}</h3>
        <ul>
          <li>
            {tr(
              "48 项并行查看，核对首尾、行号和跨单元回读。",
              "Read 48 items concurrently. Check boundaries, line numbers and retrieval across cells.",
            )}
          </li>
          <li>
            {tr(
              "同一处改动分开执行、按阶段合并、通过 exec 合并。核对最终文件、退出码和失败后的停机位置。",
              "Apply the same edit separately, in stages and in one exec call. Check the final files, exit code and stopping point after failure.",
            )}
          </li>
          <li>
            {tr(
              "补丁第二段故意失配，检查错误是否能指向准确段落，以及附带命令是否被跳过。",
              "Deliberately mismatch the second patch hunk. Check that the error identifies it and skips the attached command.",
            )}
          </li>
        </ul>
        <p>
          {tr(
            "一次固定回放的 99 个调用中，可见预览从 512,533 字节减至 468,057 字节。它反映传输变化。模型实际会调用哪些工具，仍需用自主编程任务单独观测。",
            "Across 99 calls in one fixed replay, visible previews fell from 512,533 to 468,057 bytes. This measures data transfer. Autonomous coding trials reveal which tools a model actually uses.",
          )}
        </p>
      </article>
    </>
  );
}
function OtherMethods() {
  return (
    <>
      <article className="card prose">
        <h2>{tr("浏览器 BU 与原生应用 CU", "Browser use (BU) and computer use (CU)")}</h2>
        <p>
          {tr(
            "在独立本地测试窗口生成随机场次，只告诉模型要登记的场次与需要返回的回执。以服务端实际提交、截图调用、回读图中六位数字三者吻合为通过。保留连接失败与窗口丢失。模拟协议回放和真实交互分开记录。",
            "Generate random events in an isolated local window. Give only the event to register for and the required receipt. Require a matching server submission, screenshot call and six-digit code read from that image. Keep connection failures and lost windows. Separate protocol replays from live interactions.",
          )}
        </p>
        <Evidence
          columns={[
            tr("Helium high 构建", "Helium high build"),
            tr("BU 通过 / 尝试", "BU passed / tried"),
            tr("CU 通过 / 尝试", "CU passed / tried"),
          ]}
          rows={[
            ["unified", "4 / 4", "4 / 4"],
            ["hybrid", "3 / 3", "3 / 3"],
            ["roles", "3 / 3", "0 / 1"],
            ["span", "3 / 3", "3 / 3"],
          ]}
        />
        <p>
          {tr(
            "roles 的一次原生任务未找到窗口，也没有提交记录。这些重复验收用于定位兼容性问题，不推断整体成功率。",
            "One native task on the roles build lost the window and recorded no submission. These repeats diagnose compatibility. They cannot establish a general success rate.",
          )}
        </p>
      </article>
      <article className="card prose">
        <h2>{tr("实片质检、创作与盲评", "Video quality checks and blind creative review")}</h2>
        <p>
          {tr(
            "将时间轴拆成不重叠的等长片段，冻结输入及标准答案。质检分别评估答案正确性和交付格式。创作任务随机匿名为 A / B，先核验可渲染性、可重复性和视觉效果，再解盲查看时间与用量。",
            "Split the timeline into equal, non-overlapping segments. Freeze inputs and reference answers. Score correctness and format separately. Randomize creative outputs as A or B. Check rendering, repeatability and visual quality before revealing time and usage.",
          )}
        </p>
        <div className="scroll">
          <Evidence
            columns={[
              tr("场景", "Scenario"),
              tr("对数", "Pairs"),
              tr("直连 → 开启", "Direct → On"),
              tr("用时"),
              "Token",
            ]}
            rows={[
              [tr("实片质检复测", "Video QA retest"), 24, "84.07 → 98.11", "−28.7%", "−31.0%"],
              [tr("镜头创作", "Shot creation"), 12, "87.48 → 82.92", "−2.3%", "+10.5%"],
              [tr("精修复测", "Polish retest"), 12, "82.70 → 80.09", "−12.8%", "−16.6%"],
              [tr("索引编程首轮", "First indexing task"), 12, "89.32 → 89.03", "+33.7%", "+26.3%"],
            ]}
          />
        </div>
        <p>
          {tr(
            "历史创作由单名评委盲评，主观差异需单独说明。这里仅保留方法和汇总，不含私有媒体。表内结果不参与编程对照计分。",
            "One reviewer scored historical creative work blind. Consider reviewer subjectivity separately. These summaries omit private media and do not enter coding scores.",
          )}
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
          <h1>{tr("评测方法")}</h1>
          <p>
            {tr(
              "先约定怎样算完成，再比较完成任务所需的时间和用量。",
              "Define completion first, then compare the time and usage needed to get there.",
            )}
          </p>
        </div>
      </div>
      <Segments
        label={tr("评测方法")}
        value={tab}
        change={setTab}
        labels={{
          protocol: tr("编程对照", "Coding trials"),
          modes: tr("模式说明"),
          diagnostics: tr("调用分析与回放", "Calls & replay"),
          other: tr("界面与媒体任务", "UI & media"),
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
