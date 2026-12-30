import { useEffect, useState, type FormEvent } from "react";
import {
  api,
  PAGE_SIZE,
  type Chat,
  type InboundMessage,
  type Instance,
  type Message,
} from "../api";
import { ErrorState, Hero, Skeleton, Tiny } from "../parts";

export function InboxView({ tenantScope }: { tenantScope: string }) {
  const [instances, setInstances] = useState<Instance[]>([]);
  const [stored, setStored] = useState<InboundMessage[]>([]);
  const [hasEarlier, setHasEarlier] = useState(false);
  const [instanceId, setInstanceId] = useState("");
  const [chats, setChats] = useState<Chat[]>([]);
  const [chatId, setChatId] = useState("");
  const [messages, setMessages] = useState<Message[]>([]);
  const [draft, setDraft] = useState("");
  const [lock, setLock] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    api
      .instances()
      .then((instanceRows) => {
        const visible = instanceRows.filter(
          (instance) => !tenantScope || instance.tenant_id === tenantScope,
        );
        setInstances(visible);
        setInstanceId((current) =>
          visible.some((instance) => instance.id === current) ? current : (visible[0]?.id ?? ""),
        );
      })
      .catch((err: unknown) =>
        setError(err instanceof Error ? err.message : "Failed to load inbox"),
      )
      .finally(() => setLoading(false));
  }, [tenantScope]);

  useEffect(() => {
    if (!instanceId) return;
    let current = true;
    // The engine knows its own chats. Stored messages add the ones it has
    // forgotten since a restart.
    Promise.all([api.chats(instanceId), api.inbound({ instance_id: instanceId, limit: "500" })])
      .then(([rows, recent]) => {
        if (!current) return;
        const merged = new Map(rows.map((chat) => [chat.remote_jid, chat]));
        for (const item of recent) {
          if (merged.has(item.chat_id)) continue;
          merged.set(item.chat_id, {
            remote_jid: item.chat_id,
            name: item.push_name,
            unread_count: null,
          });
        }
        const list = [...merged.values()];
        setChats(list);
        setChatId((id) => (merged.has(id) ? id : (list[0]?.remote_jid ?? "")));
      })
      .catch((err: unknown) => {
        if (current) setError(err instanceof Error ? err.message : "Failed to load chats");
      });
    return () => {
      current = false;
    };
  }, [instanceId]);

  useEffect(() => {
    if (!instanceId || !chatId) return;
    let current = true;
    setMessages([]);
    setStored([]);
    setHasEarlier(false);
    api
      .messages(instanceId, chatId)
      .then((rows) => current && setMessages(rows))
      .catch(() => undefined);
    api
      .inbound({ instance_id: instanceId, chat_id: chatId })
      .then((rows) => {
        if (!current) return;
        setStored(rows);
        setHasEarlier(rows.length === PAGE_SIZE);
      })
      .catch((err: unknown) => {
        if (current) setError(err instanceof Error ? err.message : "Failed to load messages");
      });
    api
      .recipientState(instanceId, chatId)
      .then((state) => {
        if (!current) return;
        if (state.opted_out) setLock("Contact opted out. Replies are locked.");
        else if (state.in_cooldown) setLock("Contact is in cooldown. Replies are locked.");
        else setLock(null);
      })
      .catch(() => current && setLock(null));
    return () => {
      current = false;
    };
  }, [chatId, instanceId]);

  async function loadEarlier() {
    const oldest = stored.at(-1);
    if (!oldest) return;
    try {
      const rows = await api.inbound({
        instance_id: instanceId,
        chat_id: chatId,
        before: oldest.id,
      });
      // Ignore the answer if another thread was opened meanwhile.
      setStored((now) => (now.at(-1)?.id === oldest.id ? [...now, ...rows] : now));
      setHasEarlier(rows.length === PAGE_SIZE);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load messages");
    }
  }

  // The engine and the store can both hold a message; show it once, in order.
  // The engine has the latest text, the store knows what kind it was.
  const byId = new Map<string, ThreadItem>();
  for (const item of stored) {
    byId.set(item.provider_message_id, {
      id: item.provider_message_id,
      fromMe: item.from_me,
      text: item.text ?? "",
      at: item.message_timestamp ?? Date.parse(item.created_at) / 1000,
      stored: item,
    });
  }
  for (const message of messages) {
    const known = byId.get(message.id);
    byId.set(message.id, {
      id: message.id,
      fromMe: message.from_me,
      text: message.text || known?.text || "",
      at: message.timestamp ?? known?.at ?? 0,
      stored: known?.stored,
    });
  }
  const thread = [...byId.values()].sort((a, b) => a.at - b.at);

  async function send(event: FormEvent) {
    event.preventDefault();
    if (!draft.trim() || lock || !chatId) return;
    try {
      await api.stageSend(instanceId, chatId, draft.trim());
      setDraft("");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Unable to stage reply");
    }
  }

  if (loading) return <Skeleton />;

  return (
    <section className="space-y-4">
      <Hero title="Inbox" copy="Shared threads across connected numbers. Replies are draft-gated." />
      {error ? <ErrorState message={error} /> : null}
      <select
        value={instanceId}
        onChange={(event) => setInstanceId(event.target.value)}
        className="input border border-[var(--line)] bg-[var(--surface)] px-2 py-1.5 text-sm"
      >
        {instances.map((instance) => (
          <option key={instance.id} value={instance.id}>
            {instance.name}
          </option>
        ))}
      </select>
      <div className="card grid h-[max(520px,calc(100vh-230px))] grid-rows-[160px_1fr] overflow-hidden lg:grid-cols-[240px_1fr_220px] lg:grid-rows-1">
        <div className="min-h-0 overflow-y-auto border-r border-[var(--line)]">
          {chats.length === 0 ? (
            <p className="p-3 text-sm text-[var(--text-3)]">No threads on this number.</p>
          ) : (
            chats.map((chat) => (
              <button
                key={chat.remote_jid}
                onClick={() => setChatId(chat.remote_jid)}
                className={`block w-full border-b border-[var(--line)] px-3 py-2 text-left ${
                  chatId === chat.remote_jid ? "bg-[var(--elevated)]" : "hover:bg-[var(--hover)]"
                }`}
              >
                <p className="text-sm">{chat.name ?? chat.remote_jid}</p>
                <p className="mono text-xs text-[var(--text-3)]">{chat.remote_jid}</p>
              </button>
            ))
          )}
        </div>
        <div className="flex min-h-0 min-w-0 flex-col">
          <div className="border-b border-[var(--line)] px-3 py-2 text-sm">
            {chatId || "Select a thread"}
          </div>
          {/* Reversed, so it opens at the newest message and stays put when
              earlier ones are added above. */}
          <div className="flex min-h-0 flex-1 flex-col-reverse overflow-y-auto">
            <div className="mb-auto w-full space-y-2 p-3">
              {hasEarlier ? <Tiny onClick={() => void loadEarlier()}>Show earlier</Tiny> : null}
              {thread.map((item) => (
                <div
                  key={item.id}
                  className={`max-w-[80%] rounded-[10px] px-3 py-2 text-sm ${
                    item.fromMe
                      ? "ml-auto bg-[#065f46] text-white"
                      : "bg-[var(--elevated)]"
                  }`}
                >
                  <MessageBody item={item} />
                </div>
              ))}
            </div>
          </div>
          {lock ? (
            <p className="border-t border-[var(--line)] px-3 py-2 text-sm text-[var(--amber)]">
              {lock}
            </p>
          ) : null}
          <form onSubmit={send} className="flex gap-2 border-t border-[var(--line)] p-3">
            <input
              value={draft}
              disabled={!!lock || !chatId}
              onChange={(event) => setDraft(event.target.value)}
              className="input min-w-0 flex-1 border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
              placeholder="Stage a reply"
            />
            <button
              disabled={!!lock || !chatId}
              className="btn bg-[var(--accent)] px-3 py-2 text-sm font-semibold text-[var(--accent-ink)] disabled:opacity-40"
            >
              Stage
            </button>
          </form>
        </div>
        <aside className="border-l border-[var(--line)] p-3 text-sm">
          <p className="text-xs text-[var(--text-3)]">Contact</p>
          <p className="mono mt-1 text-xs">{chatId || "—"}</p>
          <p className="mt-3 text-xs text-[var(--text-3)]">Instance</p>
          <p className="mt-1">{instances.find((item) => item.id === instanceId)?.name ?? "—"}</p>
        </aside>
      </div>
    </section>
  );
}

type ThreadItem = {
  id: string;
  fromMe: boolean;
  text: string;
  at: number;
  stored?: InboundMessage;
};

const KIND_LABEL: Record<string, string> = {
  image: "Photo",
  video: "Video",
  audio: "Audio",
  voice: "Voice note",
  document: "Document",
  sticker: "Sticker",
  location: "Location",
  contact: "Contact",
  poll: "Poll",
  reaction: "Reaction",
};

function fileSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function MessageBody({ item }: { item: ThreadItem }) {
  const { stored, text } = item;
  if (stored?.media) {
    return (
      <>
        <MessageFile message={stored} />
        {text ? <p className="mt-2 whitespace-pre-wrap break-words">{text}</p> : null}
      </>
    );
  }
  if (text) return <span className="whitespace-pre-wrap break-words">{text}</span>;
  const label = stored?.kind ? (KIND_LABEL[stored.kind] ?? "Unsupported message") : "(no text)";
  return <span className="opacity-70">{label}</span>;
}

/** The file is fetched from WhatsApp only when somebody opens it. */
function MessageFile({ message }: { message: InboundMessage }) {
  const [url, setUrl] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const kind = message.kind ?? "document";
  const media = message.media;
  const label = KIND_LABEL[kind] ?? "File";

  useEffect(() => () => void (url && URL.revokeObjectURL(url)), [url]);

  async function open() {
    setBusy(true);
    setError(null);
    try {
      setUrl(URL.createObjectURL(await api.file(message.id)));
    } catch (err) {
      setError(err instanceof Error ? err.message : "Unable to open the file");
    } finally {
      setBusy(false);
    }
  }

  const name = media?.file_name ?? label;
  const about = [name, media?.size ? fileSize(media.size) : null].filter(Boolean).join(" · ");
  if (media?.view_once) return <span className="opacity-70">{label}, view once. Open it on the phone.</span>;
  if (url && (kind === "image" || kind === "sticker")) {
    return <img src={url} alt={label} className="max-h-72 min-h-8 min-w-8 max-w-full rounded-md" />;
  }
  if (url && kind === "video") return <video src={url} controls className="max-h-72 max-w-full" />;
  if (url && (kind === "audio" || kind === "voice")) {
    return <audio src={url} controls className="max-w-full" />;
  }
  return (
    <>
      {url ? (
        <a href={url} download={name} className="break-all underline">
          Save {about}
        </a>
      ) : (
        <button
          type="button"
          disabled={busy}
          onClick={() => void open()}
          className="btn min-h-8 max-w-full break-all border border-current px-2 py-1 text-left text-xs"
        >
          {busy ? "Fetching…" : `Open ${about}`}
        </button>
      )}
      {error ? <p className="mt-1 text-xs text-[var(--amber)]">{error}</p> : null}
    </>
  );
}
