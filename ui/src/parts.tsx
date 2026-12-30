import { useLayoutEffect, useRef, type ReactNode } from "react";

export function Hero({ title, copy }: { title: string; copy: string }) {
  return (
    <div>
      <h1 className="text-2xl font-semibold">{title}</h1>
      <p className="mt-1 text-sm text-[var(--text-2)]">{copy}</p>
    </div>
  );
}

export function HealthCard({
  label,
  value,
  detail,
}: {
  label: string;
  value: string;
  detail: string;
}) {
  return (
    <div className="card p-3">
      <p className="text-xs text-[var(--text-3)]">{label}</p>
      <p className="mt-1 text-xl font-semibold">{value}</p>
      <p className="mt-1 text-xs text-[var(--text-2)]">{detail}</p>
    </div>
  );
}

export function Pill({
  children,
  tone,
}: {
  children: ReactNode;
  tone: "green" | "amber" | "red" | "sky" | "zinc";
}) {
  const color =
    tone === "green"
      ? "var(--accent)"
      : tone === "amber"
        ? "var(--amber)"
        : tone === "red"
          ? "var(--red)"
          : tone === "sky"
            ? "var(--sky)"
            : "var(--text-2)";
  return (
    <span className="badge px-2 py-0.5 text-xs" style={{ color, background: "var(--elevated)" }}>
      {children}
    </span>
  );
}

export function Progress({ value, max }: { value: number; max: number }) {
  const pct = Math.min(100, Math.round((value / Math.max(max, 1)) * 100));
  return (
    <div className="h-1.5 w-24 rounded-[999px] bg-[var(--elevated)]">
      <div className="h-1.5 rounded-[999px] bg-[var(--accent)]" style={{ width: `${pct}%` }} />
    </div>
  );
}

export function Bars({ values }: { values: number[] }) {
  const max = Math.max(1, ...values);
  return (
    <svg width="96" height="24" aria-hidden="true">
      {values.map((value, index) => {
        const height = value === 0 ? 2 : Math.max(3, (value / max) * 22);
        return (
          <rect
            key={index}
            x={index * 4}
            y={24 - height}
            width="3"
            height={height}
            fill={value === 0 ? "var(--line-strong)" : "var(--accent)"}
          />
        );
      })}
    </svg>
  );
}

export function Tiny({ children, onClick }: { children: ReactNode; onClick: () => void }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="btn border border-[var(--line)] px-2 py-1 text-xs"
    >
      {children}
    </button>
  );
}

/**
 * The browser's own modal dialog: the page behind cannot be reached, Escape
 * closes only the top one, and focus goes back to whatever opened it.
 */
export function Dialog({
  label,
  onClose,
  className = "",
  children,
}: {
  label: string;
  onClose: () => void;
  className?: string;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  // Layout effects are undone while the element is still on the page, which
  // closing needs in order to hand focus back.
  useLayoutEffect(() => {
    const dialog = ref.current;
    dialog?.showModal();
    dialog?.querySelector<HTMLElement>("[data-autofocus]")?.focus();
    return () => dialog?.close();
  }, []);
  return (
    <dialog
      ref={ref}
      aria-label={label}
      className={`dialog ${className}`}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      {children}
    </dialog>
  );
}

function DialogHeader({ title, onClose }: { title: string; onClose: () => void }) {
  return (
    <div className="mb-3 flex items-center justify-between">
      <h2 className="text-sm font-semibold">{title}</h2>
      <button type="button" onClick={onClose} className="text-xs text-[var(--text-3)]">
        Close
      </button>
    </div>
  );
}

type DialogProps = { title: string; onClose: () => void; children: ReactNode };

export function Modal({ title, onClose, children }: DialogProps) {
  return (
    <Dialog
      label={title}
      onClose={onClose}
      className="m-auto max-h-[calc(100vh-2rem)] w-[calc(100vw-2rem)] max-w-md overflow-y-auto"
    >
      <div className="card p-4">
        <DialogHeader title={title} onClose={onClose} />
        {children}
      </div>
    </Dialog>
  );
}

export function Drawer({ title, onClose, children }: DialogProps) {
  return (
    <Dialog label={title} onClose={onClose} className="ml-auto h-full max-h-none w-full max-w-[520px]">
      <div className="h-full overflow-y-auto border-l border-[var(--line)] bg-[var(--surface)] p-4">
        <DialogHeader title={title} onClose={onClose} />
        {children}
      </div>
    </Dialog>
  );
}

export function Skeleton() {
  return <div className="card h-32 animate-pulse bg-[var(--elevated)]" />;
}

export function Empty({ title, copy }: { title: string; copy: string }) {
  return (
    <div className="card p-6">
      <p className="text-sm font-medium">{title}</p>
      <p className="mt-1 text-sm text-[var(--text-3)]">{copy}</p>
    </div>
  );
}

export function ErrorState({ message }: { message: string }) {
  return <p className="text-sm text-[var(--red)]">{message}</p>;
}
