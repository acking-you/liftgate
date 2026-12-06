import type * as React from "react";
import { useState } from "react";
import { FlaskConical, Plus, Trash2 } from "lucide-react";
import { Modal } from "@/components/ui/dialog";
import { Note, Select } from "@/components/ui";
import { errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import { type DropHow, ERROR_GROUPS, fragmentOf, type RoutingApi, withoutIds } from "@/lib/routing";
import type { ErrorClass, InstanceView, RouteGraph, RouteNode, RouteTrace } from "@/types/routing";
import { TraceSteps } from "../Traces";

/** Saves the selected nodes in the fragment library. */
export function SaveFragmentModal({
  open,
  onOpenChange,
  api,
  nodes,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  api: RoutingApi;
  nodes: readonly RouteNode[];
  onSaved: (message: string) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.picker;
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [error, setError] = useState<string | null>(null);
  const valid = /^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$/.test(name);
  const save = async (): Promise<void> => {
    setError(null);
    try {
      await api.saveFragment(name, { description: description.trim() || undefined, fragment: fragmentOf(withoutIds(nodes)) });
      onSaved(t.fragmentSaved(name));
      setName("");
      setDescription("");
      onOpenChange(false);
    } catch (err) {
      setError(errorMessage(err));
    }
  };
  return (
    <Modal open={open} onOpenChange={onOpenChange} title={m.routing.graph.saveFragment}>
      <div className="mt-4 flex flex-col gap-3">
        <label className="flex flex-col gap-1">
          <span className="lg-label">{t.fragmentName}</span>
          <input className="lg-input lg-num w-full" value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        <label className="flex flex-col gap-1">
          <span className="lg-label">{t.fragmentDescription}</span>
          <input className="lg-input w-full" value={description} onChange={(e) => setDescription(e.target.value)} />
        </label>
        {error && <Note tone="err">{error}</Note>}
        <div className="flex justify-end">
          <button type="button" className="lg-btn" data-variant="primary" disabled={!valid || nodes.length === 0} onClick={() => void save()}>
            {m.routing.graph.saveFragment}
          </button>
        </div>
      </div>
    </Modal>
  );
}

/** Dropping a card on another: group them, or move it there. */
export function DropMenu({
  open,
  onOpenChange,
  target,
  onChoose,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  target: RouteNode | null;
  onChoose: (how: DropHow) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.graph;
  const group = target?.kind === "pool" || target?.kind === "chain";
  return (
    <Modal open={open} onOpenChange={onOpenChange} title={t.dropTitle}>
      <div className="mt-4 flex flex-wrap gap-2">
        <button type="button" className="lg-btn" onClick={() => onChoose("pool")}>
          {t.wrapPool}
        </button>
        <button type="button" className="lg-btn" onClick={() => onChoose("chain")}>
          {t.wrapChain}
        </button>
        {group && (
          <button type="button" className="lg-btn" onClick={() => onChoose("into")}>
            {t.dropInto}
          </button>
        )}
        <button type="button" className="lg-btn" data-variant="ghost" onClick={() => onChoose("before")}>
          {t.moveTo + " " + (target?.instance ?? target?.id ?? "")}
        </button>
      </div>
    </Modal>
  );
}

/** Routes an imagined request with the draft. */
export function SimulateModal({
  open,
  onOpenChange,
  api,
  draftId,
  graph,
  instances,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  api: RoutingApi;
  /** The open draft; without one, a draft is opened for the run and dropped after it. */
  draftId: string | undefined;
  graph: RouteGraph;
  instances: readonly InstanceView[];
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.simulate;
  const [model, setModel] = useState("");
  const [failures, setFailures] = useState<Array<{ instance: string; error: ErrorClass }>>([]);
  const [trace, setTrace] = useState<RouteTrace | null>(null);
  const [error, setError] = useState<string | null>(null);
  const run = async (): Promise<void> => {
    setError(null);
    try {
      let id = draftId;
      let opened = false;
      if (!id) {
        id = (await api.open("config")).id;
        opened = true;
      }
      const result = await api.simulate(id, { model: model.trim() || undefined, route: graph.id, failures });
      setTrace(result);
      if (opened) await api.discard(id);
    } catch (err) {
      setError(errorMessage(err));
    }
  };
  return (
    <Modal open={open} onOpenChange={onOpenChange} title={t.title} description={t.hint} className="max-w-2xl">
      <div className="mt-4 flex flex-col gap-3">
        <label className="flex flex-col gap-1">
          <span className="lg-label">{t.model}</span>
          <input className="lg-input lg-num w-full" value={model} onChange={(e) => setModel(e.target.value)} placeholder="gpt-5.4" />
        </label>
        <div className="flex flex-col gap-1.5">
          <span className="lg-label">{t.failures}</span>
          {failures.map((f, i) => (
            <div key={i} className="flex gap-2">
              <Select
                value={f.instance}
                onChange={(v) => setFailures((all) => all.map((x, j) => (j === i ? { ...x, instance: v } : x)))}
                ariaLabel={t.failures}
                options={instances.map((x) => ({ value: x.id, label: x.id }))}
              />
              <Select
                value={f.error}
                onChange={(v) => setFailures((all) => all.map((x, j) => (j === i ? { ...x, error: v as ErrorClass } : x)))}
                ariaLabel={t.failures}
                options={ERROR_GROUPS.flatMap((g) => g.classes).map((c) => ({ value: c, label: m.routing.classes[c] }))}
              />
              <button type="button" className="lg-btn" data-variant="ghost" data-icon="true" onClick={() => setFailures((all) => all.filter((_, j) => j !== i))}>
                <Trash2 aria-hidden="true" />
              </button>
            </div>
          ))}
          <button
            type="button"
            className="lg-btn self-start"
            data-size="sm"
            onClick={() => setFailures((all) => [...all, { instance: instances[0]?.id ?? "", error: "quota_exhausted" }])}
          >
            <Plus aria-hidden="true" /> {t.addFailure}
          </button>
        </div>
        <div className="flex justify-end">
          <button type="button" className="lg-btn" data-variant="primary" onClick={() => void run()}>
            <FlaskConical aria-hidden="true" /> {t.run}
          </button>
        </div>
        {error && <Note tone="err">{error}</Note>}
        {trace && <TraceSteps trace={trace} />}
      </div>
    </Modal>
  );
}
