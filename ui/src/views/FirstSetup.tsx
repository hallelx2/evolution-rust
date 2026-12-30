import { useState, type FormEvent } from "react";
import { api, ApiError } from "../api";

/** Creates the first organisation on an empty server, then shows its token once. */
export function FirstSetup({
  onSignIn,
  onCancel,
}: {
  onSignIn: (token: string) => Promise<void>;
  onCancel: () => void;
}) {
  const [values, setValues] = useState({ secret: "", organization_name: "", tenant_name: "" });
  const [token, setNewToken] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try {
      setNewToken((await api.bootstrap(values)).overseer_token);
    } catch (err) {
      const status = err instanceof ApiError ? err.status : 0;
      setError(
        status === 404
          ? "This server was started without BOOTSTRAP_SECRET. Set it and restart."
          : status === 401
            ? "That is not this server's BOOTSTRAP_SECRET."
            : status === 409
              ? "This server is already set up. Sign in with its token."
              : err instanceof Error
                ? err.message
                : "Setup failed",
      );
    } finally {
      setBusy(false);
    }
  }

  const primary =
    "btn w-full bg-[var(--accent)] px-4 py-2 text-sm font-semibold text-[var(--accent-ink)]";
  if (token) {
    return (
      <div>
        <h1 className="mt-3 text-2xl font-semibold">Save your token</h1>
        <p className="mt-2 text-sm text-[var(--text-2)]">
          This is how you sign in. It is shown only once, so keep it in a password manager.
        </p>
        <code
          data-testid="new-token"
          className="mt-6 block border border-[var(--line)] bg-[var(--surface)] px-3 py-2 text-sm break-all select-all"
        >
          {token}
        </code>
        <button type="button" onClick={() => void onSignIn(token)} className={`mt-6 ${primary}`}>
          I saved it, continue
        </button>
      </div>
    );
  }

  const fields = [
    ["secret", "BOOTSTRAP_SECRET from your .env file", "password"],
    ["organization_name", "Organisation name", "text"],
    ["tenant_name", "First team or client", "text"],
  ] as const;
  return (
    <div>
      <h1 className="mt-3 text-2xl font-semibold">Set up this server</h1>
      <form onSubmit={submit} className="mt-6 space-y-4">
        {fields.map(([name, label, type]) => (
          <label key={name} className="block text-sm text-[var(--text-2)]">
            {label}
            <input
              name={name}
              type={type}
              required
              value={values[name]}
              onChange={(event) => setValues({ ...values, [name]: event.target.value })}
              className="input mt-2 w-full border border-[var(--line)] bg-[var(--surface)] px-3 py-2 text-sm"
              autoComplete="off"
            />
          </label>
        ))}
        {error ? <p className="text-sm text-[var(--red)]">{error}</p> : null}
        <button type="submit" disabled={busy} className={primary}>
          {busy ? "Setting up…" : "Create"}
        </button>
      </form>
      <button
        type="button"
        onClick={onCancel}
        className="mt-6 text-left text-sm text-[var(--text-2)] underline"
      >
        Back to sign in
      </button>
    </div>
  );
}
