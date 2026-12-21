import { redirect } from "next/navigation";

// Redirect before the dashboard shell can stream and start prefetching.
// A legacy bookmark should open the composer regardless of stale query keys.
export function GET() {
  redirect("/app?action=new-agent");
}
