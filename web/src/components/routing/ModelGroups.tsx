import type * as React from "react";
import { useMemo, useState } from "react";
import { ChevronRight, Plus, Trash2, X } from "lucide-react";
import { Button, Note, Select } from "@/components/ui";
import { Modal } from "@/components/ui/dialog";
import { useRevisionResource } from "@/hooks/useResource";
import { useI18n } from "@/lib/i18n";
import {
  graphInstances,
  groupFromModel,
  groupShares,
  modelsByInstance,
  normalizeGroup,
  type RoutingApi,
  sharedModels,
  validGroupName,
} from "@/lib/routing";
import type { GroupMember, InstanceView, ModelGroup, Op, RouteGraph } from "@/types/routing";
import type { Draft } from "./draft";

/** The group being edited: its name now, the name it was saved under (`null`: new), its members. */
interface Editing {
  name: string;
  original: string | null;
  group: ModelGroup;
}

/**
 * The graph's model groups: several instances' models offered as one model, shared out by
 * weight. Edits go into the draft like every other routing change.
 */
export function ModelGroups({
  api,
  graph,
  draft,
  instances,
}: {
  api: RoutingApi;
  graph: RouteGraph;
  draft: Draft;
  instances: readonly InstanceView[];
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.modelGroups;
  const catalog = useRevisionResource(() => api.catalog(graph.id), `catalog:${graph.id}`, graph.revision ?? 0).data;
  const [editing, setEditing] = useState<Editing | null>(null);
  const [error, setError] = useState<string | null>(null);
  const groups = graph.model_groups ?? {};
  const names = Object.keys(groups).sort();

  const models = useMemo(() => (catalog ? modelsByInstance(catalog) : {}), [catalog]);
  const shared = useMemo(() => (catalog ? sharedModels(catalog).filter((id) => !(id in groups)) : []), [catalog, groups]);
  // The graph's own instances first: a member outside the graph takes no requests.
  const instanceOptions = useMemo(
    () => [...new Set([...graphInstances(graph, instances), ...instances].map((i) => i.id))].map((id) => ({ value: id, label: id })),
    [graph, instances],
  );
  /** A member on the first instance `members` does not use yet. */
  const nextMember = (members: readonly GroupMember[]): GroupMember => ({
    instance: instanceOptions.find((o) => !members.some((member) => member.instance === o.value))?.value ?? "",
    weight: 1,
  });

  const open = (next: Editing): void => {
    setError(null);
    setEditing(next);
  };
  const close = (): void => setEditing(null);
  const setMembers = (patch: (members: GroupMember[]) => GroupMember[]): void =>
    setEditing((e) => (e ? { ...e, group: { ...e.group, members: patch(e.group.members) } } : e));
  const setMember = (index: number, patch: Partial<GroupMember>): void =>
    setMembers((members) => members.map((member, i) => (i === index ? { ...member, ...patch } : member)));

  const save = async (): Promise<void> => {
    if (!editing) return;
    const name = editing.name.trim();
    const group = normalizeGroup(name, editing.group);
    const problem = !validGroupName(name) ? t.badName : group.members.length === 0 ? t.noMembers : null;
    setError(problem);
    if (problem) return;
    const ops: Op[] = [];
    if (editing.original !== null && editing.original !== name) {
      ops.push({ op: "remove_model_group", route: graph.id, name: editing.original });
    }
    ops.push({ op: "set_model_group", route: graph.id, name, group });
    if (await draft.edit(ops)) close();
  };
  const remove = async (name: string): Promise<void> => {
    if (await draft.edit([{ op: "remove_model_group", route: graph.id, name }])) close();
  };

  const shares = editing ? groupShares(editing.group) : [];
  return (
    <div className="flex flex-col gap-2 border-t border-line pt-3">
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="flex min-w-0 flex-wrap items-baseline gap-x-2">
          <h3 className="lg-section-title m-0">{t.title}</h3>
          <p className="lg-hint m-0">{t.hint}</p>
        </div>
        <Button
          size="sm"
          onClick={() => open({ name: "", original: null, group: { members: [nextMember([])] } })}
        >
          <Plus aria-hidden="true" /> {t.add}
        </Button>
      </div>
      {names.length > 0 && (
        <ul className="m-0 list-none divide-y divide-line rounded-lg border border-line p-0">
          {names.map((name) => {
            const group = groups[name] ?? { members: [] };
            const groupShare = groupShares(group);
            return (
              <li key={name}>
                <button
                  type="button"
                  className="flex w-full min-w-0 flex-wrap items-center gap-x-3 gap-y-0.5 px-3 py-2 text-left text-[12.5px] hover:bg-hover"
                  onClick={() => open({ name, original: name, group: structuredClone(group) })}
                >
                  <span className="lg-num font-medium text-fg [overflow-wrap:anywhere]">{name}</span>
                  {group.label && <span className="text-fg-2">{group.label}</span>}
                  <span className="lg-num min-w-0 flex-1 basis-40 text-fg-3 [overflow-wrap:anywhere]">
                    {group.members
                      .map((member, i) => `${member.instance}${member.model ? ` (${member.model})` : ""} ${groupShare[i] ?? 0}%`)
                      .join(" · ")}
                  </span>
                  <ChevronRight className="size-4 shrink-0 text-fg-4" aria-hidden="true" />
                </button>
              </li>
            );
          })}
        </ul>
      )}
      <Modal
        open={editing !== null}
        onOpenChange={(next) => !next && close()}
        title={editing?.original ? <span className="lg-num">{editing.original}</span> : t.newTitle}
        description={t.about}
        className="max-w-[680px]"
      >
        {editing && (
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              void save();
            }}
          >
            {editing.original === null && shared.length > 0 && (
              <Select
                value=""
                onChange={(model) => catalog && model && open({ name: model, original: null, group: groupFromModel(catalog, model) })}
                ariaLabel={t.fromShared}
                options={[{ value: "", label: t.fromShared }, ...shared.map((id) => ({ value: id, label: id }))]}
              />
            )}
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="flex min-w-0 flex-col">
                <span className="lg-label">{t.name}</span>
                <input
                  className="lg-input lg-num"
                  value={editing.name}
                  placeholder="claude-opus-5-5"
                  onChange={(e) => setEditing({ ...editing, name: e.target.value })}
                />
                <span className="lg-hint mt-1.5">{t.nameHint}</span>
              </label>
              <label className="flex min-w-0 flex-col">
                <span className="lg-label">{t.label}</span>
                <input
                  className="lg-input"
                  value={editing.group.label ?? ""}
                  placeholder={t.optional}
                  onChange={(e) => setEditing({ ...editing, group: { ...editing.group, label: e.target.value } })}
                />
              </label>
            </div>
            <div className="lg-table-wrap">
              <table className="lg-table">
                <thead>
                  <tr>
                    <th>{t.instance}</th>
                    <th>{t.model}</th>
                    <th>{t.weight}</th>
                    <th className="num">{t.share}</th>
                    <th aria-label={t.removeMember} />
                  </tr>
                </thead>
                <tbody>
                  {editing.group.members.map((member, i) => (
                    <tr key={i}>
                      <td>
                        <Select
                          value={member.instance}
                          onChange={(instance) => setMember(i, { instance })}
                          ariaLabel={t.instance}
                          options={instanceOptions}
                          className="w-full min-w-36"
                        />
                      </td>
                      <td>
                        <input
                          className="lg-input lg-num w-full min-w-36"
                          aria-label={t.model}
                          list={`lg-group-models-${i}`}
                          value={member.model ?? ""}
                          placeholder={editing.name || t.modelPlaceholder}
                          onChange={(e) => setMember(i, { model: e.target.value })}
                        />
                        <datalist id={`lg-group-models-${i}`}>
                          {(models[member.instance] ?? []).map((id) => (
                            <option key={id} value={id} />
                          ))}
                        </datalist>
                      </td>
                      <td>
                        <input
                          className="lg-input lg-num w-20"
                          aria-label={t.weight}
                          type="number"
                          min={0}
                          value={member.weight ?? 1}
                          onChange={(e) => setMember(i, { weight: Math.max(0, Number(e.target.value) || 0) })}
                        />
                      </td>
                      <td className="num lg-num text-fg-3">{shares[i] ?? 0}%</td>
                      <td>
                        <Button
                          size="sm"
                          variant="ghost"
                          icon
                          aria-label={t.removeMember}
                          title={t.removeMember}
                          onClick={() => setMembers((members) => members.filter((_, j) => j !== i))}
                        >
                          <X aria-hidden="true" />
                        </Button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <div>
              <Button size="sm" variant="ghost" onClick={() => setMembers((members) => [...members, nextMember(members)])}>
                <Plus aria-hidden="true" /> {t.addMember}
              </Button>
            </div>
            {(error ?? draft.error) && <Note tone="err">{error ?? draft.error}</Note>}
            <div className="flex flex-wrap items-center gap-2">
              {editing.original !== null && (
                <Button
                  size="sm"
                  variant="ghost"
                  className="hover:text-err"
                  disabled={draft.busy}
                  onClick={() => editing.original !== null && void remove(editing.original)}
                >
                  <Trash2 aria-hidden="true" /> {t.remove}
                </Button>
              )}
              <span className="flex-1" />
              <Button size="sm" variant="ghost" onClick={close}>
                {m.common.cancel}
              </Button>
              <Button type="submit" size="sm" variant="primary" disabled={draft.busy}>
                {t.save}
              </Button>
            </div>
          </form>
        )}
      </Modal>
    </div>
  );
}
