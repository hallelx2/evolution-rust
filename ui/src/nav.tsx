

export type View =
  | "fleet"
  | "inbox"
  | "approvals"
  | "automations"
  | "campaigns"
  | "calendar"
  | "safety"
  | "access"
  | "audit";

export const NAV: { group: string; items: { id: View; path: string; label: string }[] }[] =
  [
    {
      group: "Operate",
      items: [
        { id: "fleet", path: "/", label: "Fleet" },
        { id: "inbox", path: "/inbox", label: "Inbox" },
        { id: "automations", path: "/automations", label: "Automations" },
      ],
    },
    {
      group: "Outreach",
      items: [
        { id: "approvals", path: "/approvals", label: "Approvals" },
        { id: "campaigns", path: "/campaigns", label: "Campaigns" },
        { id: "calendar", path: "/calendar", label: "Calendar" },
      ],
    },
    {
      group: "Governance",
      items: [
        { id: "safety", path: "/safety", label: "Safety" },
        { id: "access", path: "/access", label: "Access" },
        { id: "audit", path: "/audit", label: "Audit" },
      ],
    },
  ];

export function NavIcon({ id }: { id: View }) {
  const common = {
    width: 16,
    height: 16,
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    strokeWidth: 1.5,
    strokeLinecap: "round" as const,
    strokeLinejoin: "round" as const,
    "aria-hidden": true,
  };
  if (id === "fleet") {
    return (
      <svg {...common}>
        <rect x="3" y="4" width="7" height="7" rx="1.5" />
        <rect x="14" y="4" width="7" height="7" rx="1.5" />
        <rect x="3" y="13" width="7" height="7" rx="1.5" />
        <rect x="14" y="13" width="7" height="7" rx="1.5" />
      </svg>
    );
  }
  if (id === "inbox") {
    return (
      <svg {...common}>
        <path d="M4 6h16v12H4z" />
        <path d="M4 13h4l2 3h4l2-3h4" />
      </svg>
    );
  }
  if (id === "automations") {
    return (
      <svg {...common}>
        <path d="M13 3L5 14h6l-1 7 8-11h-6l1-7z" />
      </svg>
    );
  }
  if (id === "approvals") {
    return (
      <svg {...common}>
        <path d="M9 11l2 2 4-4" />
        <rect x="4" y="4" width="16" height="16" rx="2" />
      </svg>
    );
  }
  if (id === "campaigns") {
    return (
      <svg {...common}>
        <path d="M4 10v4h3l6 4V6L7 10H4z" />
        <path d="M16 9.5a4 4 0 010 5" />
      </svg>
    );
  }
  if (id === "calendar") {
    return (
      <svg {...common}>
        <rect x="4" y="5" width="16" height="15" rx="2" />
        <path d="M8 3v4M16 3v4M4 10h16" />
      </svg>
    );
  }
  if (id === "safety") {
    return (
      <svg {...common}>
        <path d="M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6l8-3z" />
      </svg>
    );
  }
  if (id === "access") {
    return (
      <svg {...common}>
        <circle cx="8" cy="12" r="3" />
        <path d="M11 12h9M17 12v3" />
      </svg>
    );
  }
  return (
    <svg {...common}>
      <path d="M8 6h12M8 12h12M8 18h12" />
      <path d="M4 6h.01M4 12h.01M4 18h.01" />
    </svg>
  );
}

export const PATH_VIEW: Record<string, View> = {
  "/": "fleet",
  "/inbox": "inbox",
  "/approvals": "approvals",
  "/automations": "automations",
  "/campaigns": "campaigns",
  "/calendar": "calendar",
  "/safety": "safety",
  "/access": "access",
  "/audit": "audit",
};
