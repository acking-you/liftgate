import * as React from "react";
import { useState } from "react";
import { FilterX, SlidersHorizontal, X } from "lucide-react";
import { Button, SearchInput } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { cn } from "@/lib/utils";

/** One active filter condition, shown as a chip that removes just that condition. */
export interface FilterChip {
  key: string;
  name: string;
  swatch?: string;
  icon?: React.ReactNode;
  tone?: "err";
  onRemove: () => void;
}

/**
 * The list filter of Overview and the other record lists: a search box, one **Filters** button that
 * folds the conditions panel (`children`) open, and a removable chip per condition that is on.
 */
export function FilterBar({
  query,
  onQuery,
  placeholder,
  chips,
  active,
  onClear,
  panelId,
  children,
}: {
  query: string;
  onQuery: (query: string) => void;
  placeholder: string;
  chips: readonly FilterChip[];
  /** Whether anything (search text included) filters the list, which offers **Clear filters**. */
  active: boolean;
  onClear: () => void;
  /** Id of the folded panel, for the button's `aria-controls`. */
  panelId: string;
  children: React.ReactNode;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.overview.filters;
  const [open, setOpen] = useState(false);
  return (
    <>
      <div className="lg-toolbar">
        <SearchInput className="min-w-[200px] flex-1" value={query} onChange={onQuery} placeholder={placeholder} />
        <Button size="sm" aria-expanded={open} aria-controls={panelId} onClick={() => setOpen((o) => !o)}>
          <SlidersHorizontal />
          {t.toggle}
          {chips.length > 0 && <span className="lg-seg-count">{chips.length}</span>}
        </Button>
        {chips.map((chip) => (
          <span
            key={chip.key}
            className={cn(
              "lg-chip lg-chip-plain cursor-default",
              chip.tone === "err" ? "border-err bg-err-soft text-err" : "border-accent-solid bg-accent-soft text-accent",
            )}
          >
            {chip.swatch !== undefined && (
              <span className="lg-swatch" style={{ background: chip.swatch }} aria-hidden="true" />
            )}
            {chip.icon}
            <span className="max-w-[16rem] truncate">{chip.name}</span>
            <button
              type="button"
              className="-mr-1 inline-flex cursor-pointer rounded-full p-0.5 hover:bg-hover"
              aria-label={t.remove(chip.name)}
              title={t.remove(chip.name)}
              onClick={chip.onRemove}
            >
              <X className="h-3 w-3" />
            </button>
          </span>
        ))}
        {active && (
          <Button size="sm" variant="ghost" onClick={onClear}>
            <FilterX />
            {t.clear}
          </Button>
        )}
      </div>
      {open && (
        <div id={panelId} role="group" aria-label={t.panel}>
          {children}
        </div>
      )}
    </>
  );
}
