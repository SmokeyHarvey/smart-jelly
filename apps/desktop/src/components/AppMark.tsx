/// The small mark for where something came from: Google
/// Calendar, Gmail, Drive, GitHub, Slack, WhatsApp, LinkedIn, a call, or
/// Smart Jelly's own memory. Drawn inline so they stay crisp and need no
/// network; simplified forms of each app's mark, for attribution only.
export function AppMark({ source, size = 18 }: { source: string; size?: number }) {
  const s = { width: size, height: size, viewBox: "0 0 24 24", "aria-hidden": true } as const;
  switch (source) {
    case "calendar":
      return (
        <svg {...s}>
          <rect x="3" y="3" width="18" height="18" rx="3" fill="#fff" stroke="#4285F4" strokeWidth="1.6" />
          <rect x="3" y="3" width="18" height="5" rx="2" fill="#4285F4" />
          <text x="12" y="18" textAnchor="middle" fontSize="8.5" fontWeight="700" fill="#1a56c4" fontFamily="-apple-system,sans-serif">31</text>
        </svg>
      );
    case "gmail":
      return (
        <svg {...s}>
          <path d="M3 7.2V18a1 1 0 0 0 1 1h3V10.5l5 3.7 5-3.7V19h3a1 1 0 0 0 1-1V7.2c0-1.5-1.7-2.3-2.9-1.4L12 10.4 5.9 5.8C4.7 4.9 3 5.7 3 7.2z" fill="#EA4335" />
          <path d="M3 7.2V18a1 1 0 0 0 1 1h3V10.5L3 7.6z" fill="#4285F4" />
          <path d="M21 7.2V18a1 1 0 0 1-1 1h-3V10.5l4-2.9z" fill="#34A853" />
          <path d="M17 10.5V5.9l1.1-.1c1.2-.9 2.9 0 2.9 1.4v.4z" fill="#FBBC04" />
        </svg>
      );
    case "drive":
      return (
        <svg {...s}>
          <path d="M8.6 3.5h6.8l6.1 10.6h-6.8z" fill="#FBBC04" />
          <path d="M2.5 14.1 8.6 3.5l3.4 5.9-6.1 10.6z" fill="#34A853" />
          <path d="M5.9 20h12.2l3.4-5.9H9.3z" fill="#4285F4" />
        </svg>
      );
    case "github":
      return (
        <svg {...s}>
          <path fill="currentColor" d="M12 2a10 10 0 0 0-3.16 19.49c.5.09.68-.22.68-.48v-1.7c-2.78.6-3.37-1.34-3.37-1.34-.45-1.16-1.11-1.47-1.11-1.47-.91-.62.07-.61.07-.61 1 .07 1.53 1.03 1.53 1.03.9 1.52 2.34 1.08 2.91.83.09-.65.35-1.08.63-1.33-2.22-.25-4.55-1.11-4.55-4.94 0-1.09.39-1.98 1.03-2.68-.1-.25-.45-1.27.1-2.65 0 0 .84-.27 2.75 1.02a9.6 9.6 0 0 1 5 0c1.91-1.29 2.75-1.02 2.75-1.02.55 1.38.2 2.4.1 2.65.64.7 1.03 1.59 1.03 2.68 0 3.84-2.34 4.68-4.57 4.93.36.31.68.92.68 1.85v2.74c0 .27.18.58.69.48A10 10 0 0 0 12 2z" />
        </svg>
      );
    case "slack":
      return (
        <svg {...s}>
          <rect x="10" y="2" width="4" height="9" rx="2" fill="#36C5F0" />
          <rect x="13" y="10" width="9" height="4" rx="2" fill="#2EB67D" />
          <rect x="10" y="13" width="4" height="9" rx="2" fill="#ECB22E" />
          <rect x="2" y="10" width="9" height="4" rx="2" fill="#E01E5A" />
        </svg>
      );
    case "whatsapp":
      return (
        <svg {...s}>
          <path d="M12 3a9 9 0 0 0-7.7 13.6L3 21l4.5-1.2A9 9 0 1 0 12 3z" fill="#25D366" />
          <path d="M9 7.8c.2-.4.4-.4.7-.4h.5c.2 0 .4 0 .5.4l.7 1.7c.1.2 0 .4-.1.6l-.5.6c-.1.1-.2.3 0 .5a6 6 0 0 0 2.9 2.5c.2.1.4 0 .5-.1l.7-.8c.2-.2.4-.2.6-.1l1.6.8c.2.1.4.2.4.4 0 .5-.1 1.2-.7 1.6-.5.4-1.4.6-2.4.3a10 10 0 0 1-5.7-5.2c-.4-.9-.3-1.9.3-2.8z" fill="#fff" />
        </svg>
      );
    case "x":
      return (
        <svg {...s}>
          <path d="M17.8 3h3.1l-6.8 7.8L22 21h-6.3l-4.9-6.4L5.2 21H2.1l7.3-8.3L1.8 3h6.4l4.4 5.9zm-1.1 16.2h1.7L7.4 4.7H5.6z" fill="currentColor" />
        </svg>
      );
    case "linkedin":
      return (
        <svg {...s}>
          <rect x="2" y="2" width="20" height="20" rx="4" fill="#0A66C2" />
          <path d="M7 10h2.4v7H7zM8.2 6.3a1.3 1.3 0 1 1 0 2.6 1.3 1.3 0 0 1 0-2.6zM11 10h2.3v1c.4-.7 1.3-1.2 2.4-1.2 2 0 2.6 1.3 2.6 3.2v4h-2.4v-3.5c0-.9-.2-1.6-1.1-1.6-1 0-1.4.7-1.4 1.6V17H11z" fill="#fff" />
        </svg>
      );
    case "slides":
      return (
        <svg {...s}>
          <path d="M5 2h10l5 5v13a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z" fill="#F4B400" />
          <path d="M15 2v5h5z" fill="#F8D66D" />
          <rect x="6.5" y="10.5" width="11" height="7.5" rx="1" fill="none" stroke="#fff" strokeWidth="1.6" />
        </svg>
      );
    case "sheets":
      return (
        <svg {...s}>
          <path d="M5 2h10l5 5v13a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z" fill="#0F9D58" />
          <path d="M15 2v5h5z" fill="#87CEAC" />
          <path d="M7 11h10v7H7zM7 14.5h10M11.5 11v7" fill="none" stroke="#fff" strokeWidth="1.4" />
        </svg>
      );
    case "docs":
      return (
        <svg {...s}>
          <path d="M5 2h10l5 5v13a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z" fill="#4285F4" />
          <path d="M15 2v5h5z" fill="#A1C2FA" />
          <path d="M7.5 12h9M7.5 15h9M7.5 18h6" stroke="#fff" strokeWidth="1.5" strokeLinecap="round" />
        </svg>
      );
    case "tasks":
      return (
        <svg {...s}>
          <circle cx="12" cy="12" r="10" fill="#1A73E8" />
          <path d="m7.5 12.3 3 3 6-6.3" fill="none" stroke="#fff" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
    case "meet":
      return (
        <svg {...s} fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <rect x="3" y="6" width="13" height="12" rx="3" />
          <path d="m16 10 5-3v10l-5-3" />
        </svg>
      );
    default:
      return <img src="/jelly-icon.png" alt="" width={size} height={size} style={{ display: "block" }} />;
  }
}
