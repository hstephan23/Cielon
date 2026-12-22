import { ANTIGRAVITY_VAULT_UPLOAD_REFUSAL } from "../api";
import type { ProviderAdapter } from "./types";

/**
 * Retired provider adapter kept only so legacy "antigravity" Durable Object
 * records can be inspected (`status` / `accounts`), disconnected, forgotten,
 * or purged. Antigravity Google sign-ins are never accepted, refreshed, or
 * granted by Cielon Vault per Google Antigravity Terms of Service; Cloud uses
 * `gemini-key` (`GEMINI_API_KEY`) instead.
 */
export const antigravityAdapter: ProviderAdapter<unknown> = {
  id: "antigravity",
  parseUpload: () => ({ ok: false, message: ANTIGRAVITY_VAULT_UPLOAD_REFUSAL }),
  account: () => "Google account",
  refreshable: () => false,
  refreshDue: () => false,
  grant: () => ({ accessToken: "", expiresAt: 0 })
};
