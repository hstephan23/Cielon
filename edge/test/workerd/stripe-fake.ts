import { Response, type Request } from "miniflare";

interface Call {
  method: string;
  path: string;
  form: Record<string, string>;
  authorization: string;
}

interface FailureRule {
  path: string;
  method?: string;
  status: number;
  message?: string;
  remaining: number;
}

export const createStripeFake = () => {
  const calls: Call[] = [];
  const failures: FailureRule[] = [];
  let next = 0;
  const reply = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  return async (request: Request): Promise<Response> => {
    const url = new URL(request.url);
    if (url.pathname === "/__calls") return reply(200, { calls });
    if (url.pathname === "/__fail" && request.method === "POST") {
      const rule = (await request.json()) as { path: string; method?: string; status: number; message?: string; times?: number };
      failures.push({
        path: rule.path,
        ...(rule.method ? { method: rule.method } : {}),
        status: rule.status,
        ...(rule.message ? { message: rule.message } : {}),
        remaining: rule.times ?? 1
      });
      return reply(200, { ok: true });
    }
    const bodyText = await request.text();
    const form = bodyText ? Object.fromEntries(new URLSearchParams(bodyText)) : {};
    calls.push({
      method: request.method,
      path: url.pathname,
      form,
      authorization: request.headers.get("authorization") ?? ""
    });
    const matchIdx = failures.findIndex(
      (f) => f.remaining > 0 && f.path === url.pathname && (!f.method || f.method === request.method)
    );
    if (matchIdx >= 0) {
      const rule = failures[matchIdx]!;
      rule.remaining -= 1;
      return reply(rule.status, { error: { message: rule.message ?? `forced stripe error ${rule.status}` } });
    }
    next += 1;
    if (url.pathname === "/v1/checkout/sessions") {
      return reply(200, { id: `cs_test_${next}`, url: `https://checkout.stripe.test/c/${next}` });
    }
    if (url.pathname === "/v1/billing_portal/sessions") {
      return reply(200, { id: `bps_test_${next}`, url: `https://billing.stripe.test/p/${next}` });
    }
    if (request.method === "DELETE" && url.pathname.startsWith("/v1/subscriptions/")) {
      const id = decodeURIComponent(url.pathname.slice("/v1/subscriptions/".length));
      return reply(200, { id, status: "canceled" });
    }
    return reply(404, { error: { message: `fake Stripe has no ${url.pathname}` } });
  };
};
