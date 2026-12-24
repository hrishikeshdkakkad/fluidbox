import Link from "next/link";

/** /login on a deployment that offers no sign-in (lib/site-sign-in.ts). */
export default function SignInClosed() {
  return (
    <div style={{ minHeight: "70vh", display: "grid", placeItems: "center", padding: "48px 16px" }}>
      <div className="panel pad" style={{ width: "100%", maxWidth: 380 }}>
        <span className="wordmark">fluidbox</span>
        <h1 className="title" style={{ fontSize: 20, margin: "18px 0 0" }}>
          Sign-in is not open yet
        </h1>
        <div className="sub" style={{ marginTop: 4, marginBottom: 20 }}>
          There is no hosted fluidbox to sign in to today. You can run it on your own computer.
        </div>
        <Link href="/docs/getting-started" className="btn primary" style={{ width: "100%" }}>
          Get started
        </Link>
        <Link href="/" className="btn" style={{ width: "100%", marginTop: 10 }}>
          Back to the site
        </Link>
      </div>
    </div>
  );
}
