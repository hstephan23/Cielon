export interface ChatWake extends Record<string, SqlStorageValue> {
  chat_id: string;
  host_device: string;
  user_id: string;
  org_id: string | null;
  token: string;
  attempts: number;
  next_at: number;
}

export const validWakeRoute = (chat: string, host: string): boolean =>
  /^[A-Za-z0-9_-]{1,128}$/.test(chat) && /^[A-Za-z0-9_-]{1,128}$/.test(host);

export const PERMANENT_WAKE_REJECTIONS = new Set([400, 403]);

export const MAX_WAKE_ATTEMPTS = 1440;

export function ensureChatWakes(sql: SqlStorage): void {
  sql.exec(
    "CREATE TABLE IF NOT EXISTS chat_wake (id INTEGER PRIMARY KEY CHECK(id=1), chat_id TEXT NOT NULL, host_device TEXT NOT NULL, user_id TEXT NOT NULL, org_id TEXT, token TEXT NOT NULL, attempts INTEGER NOT NULL, next_at INTEGER NOT NULL)"
  );
  const cols = [...sql.exec("PRAGMA table_info(chat_wake)")].map((row) => String(row.name));
  if (!cols.includes("org_id")) {
    sql.exec("ALTER TABLE chat_wake ADD COLUMN org_id TEXT");
  }
}

export function queueChatWake(
  sql: SqlStorage,
  chat: string,
  host: string,
  user: string,
  now = Date.now(),
  orgId: string | null = null
): number {
  const nextAt = now + 1000;
  sql.exec(
    `INSERT INTO chat_wake (id, chat_id, host_device, user_id, org_id, token, attempts, next_at)
     VALUES (1, ?, ?, ?, ?, ?, 0, ?)
     ON CONFLICT(id) DO UPDATE SET
       chat_id=excluded.chat_id,
       host_device=excluded.host_device,
       user_id=excluded.user_id,
       org_id=excluded.org_id,
       token=excluded.token,
       attempts=0,
       next_at=excluded.next_at`,
    chat,
    host,
    user,
    orgId,
    crypto.randomUUID(),
    nextAt
  );
  return nextAt;
}

export function pendingChatWake(sql: SqlStorage): ChatWake | undefined {
  return [...sql.exec("SELECT * FROM chat_wake WHERE id=1")][0] as ChatWake | undefined;
}

export function finishChatWake(sql: SqlStorage, token: string): void {
  sql.exec("DELETE FROM chat_wake WHERE id=1 AND token=?", token);
}

export function retryChatWake(sql: SqlStorage, wake: ChatWake): void {
  const delay = Math.min(60_000, 1000 * 2 ** Math.min(wake.attempts, 6));
  sql.exec("UPDATE chat_wake SET attempts=attempts+1,next_at=? WHERE id=1 AND token=?",
    Date.now() + delay, wake.token);
}
