// Does this deployment offer sign-in? The public website can be published with
// no control plane behind it, and then "Log In" leads nowhere. Such a build
// sets FLUIDBOX_SITE_SIGN_IN=off (the hosted one does, in vercel.json).
//
// Fixed at BUILD time by next.config.ts: the public pages are static, so the
// header cannot ask at request time. This only decides what is shown. It is
// not an authorization boundary.

export function signInOffered(value: string | undefined): boolean {
  if (!value || value === "on") return true;
  if (value === "off") return false;
  throw new Error(`FLUIDBOX_SITE_SIGN_IN must be "on" or "off", got "${value}"`);
}

export const SIGN_IN_OFFERED = signInOffered(process.env.FLUIDBOX_SITE_SIGN_IN);
