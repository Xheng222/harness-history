import type { Cost } from "./bindings/Cost";
import type { Language } from "./i18n";
import { translate } from "./i18n";

const locales: Record<Language, string> = { zh: "zh-CN", en: "en" };
const DAY = 86_400_000;

const cache = new Map<string, Intl.DateTimeFormat>();
function dates(language: Language, options: Intl.DateTimeFormatOptions) {
  const key = language + JSON.stringify(options);
  let format = cache.get(key);
  if (!format) cache.set(key, (format = new Intl.DateTimeFormat(locales[language], options)));
  return format;
}

const startOfDay = (at: number) => new Date(at).setHours(0, 0, 0, 0);
export const daysAgo = (at: number) =>
  Math.round((startOfDay(Date.now()) - startOfDay(at)) / DAY);

const isThisYear = (at: number) => new Date(at).getFullYear() === new Date().getFullYear();

/** Short time for lists: the clock today, the date before. */
export function shortTime(at: number, language: Language) {
  const text = translate(language);
  const minutes = Math.floor((Date.now() - at) / 60_000);
  if (minutes < 1) return text.justNow;
  if (minutes < 60) return text.minutesAgo(minutes);
  const days = daysAgo(at);
  if (days === 0) return clock(at, language);
  if (days === 1) return text.yesterday;
  if (days < 7) return dates(language, { weekday: "short" }).format(at);
  if (isThisYear(at)) return dates(language, { month: "short", day: "numeric" }).format(at);
  return dates(language, { year: "numeric", month: "numeric", day: "numeric" }).format(at);
}

export const clock = (at: number, language: Language) =>
  dates(language, { hour: "2-digit", minute: "2-digit", hour12: false }).format(at);

export function fullTime(at: number, language: Language) {
  const year = isThisYear(at) ? undefined : "numeric";
  const options = { year, month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" };
  return dates(language, { ...options, hour12: false } as Intl.DateTimeFormatOptions).format(at);
}

export const month = (at: number, language: Language) =>
  dates(language, isThisYear(at) ? { month: "long" } : { year: "numeric", month: "long" }).format(
    at,
  );

export function duration(ms: number, language: Language) {
  const units = language === "zh" ? ["秒", "分", "时", "天"] : ["s", "m", "h", "d"];
  const [second, minute, hour, day] = units as [string, string, string, string];
  const join = (a: number, unitA: string, b: number, unitB: string) =>
    b ? `${a} ${unitA} ${b} ${unitB}` : `${a} ${unitA}`;
  if (ms < 10_000) return `${(ms / 1000).toFixed(1)} ${second}`;
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${seconds} ${second}`;
  if (seconds < 3600) return join(Math.floor(seconds / 60), minute, seconds % 60, second);
  const minutes = Math.round(seconds / 60);
  if (minutes < 1440) return join(Math.floor(minutes / 60), hour, minutes % 60, minute);
  const hours = Math.round(minutes / 60);
  return join(Math.floor(hours / 24), day, hours % 24, hour);
}

export function size(bytes: number) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value < 10 && unit > 1 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

const compact = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });
/** `1.2M` in every language. */
export const count = (value: number) => compact.format(value);

/** An estimate, or the least it was when some prices are unknown. */
export function money({ usd, is_partial: isPartial }: Cost, language: Language) {
  const amount = `$${usd.toFixed(usd < 0.01 ? 4 : 2)}`;
  return isPartial ? translate(language).atLeast(amount) : `≈ ${amount}`;
}

/** Last part of a path. */
export const baseName = (path: string) => path.split(/[\\/]/).findLast(Boolean) ?? path;
export const folderName = (path: string) => path.slice(0, path.length - baseName(path).length);

/** `claude-opus-5-6-20261101` as `Opus 5.6`. Other names are kept. */
export function modelName(model: string) {
  const parts = model.replace(/-\d{8}$/, "").split("-");
  if (parts.shift() !== "claude") return model;
  const isNumber = (part: string) => /^\d+$/.test(part);
  const words = parts.filter((part) => !isNumber(part));
  const name = words.map((word) => word.charAt(0).toUpperCase() + word.slice(1)).join(" ");
  return `${name} ${parts.filter(isNumber).join(".")}`.trim();
}

/** `mcp__github__create_issue` as tool and server. */
export function toolName(name: string): { tool: string; server: string | null } {
  const [prefix, server, ...tool] = name.split("__");
  if (prefix !== "mcp" || !server || tool.length === 0) return { tool: name, server: null };
  return { tool: tool.join("__"), server };
}
