import type { Metadata } from "next";

export const metadata: Metadata = {
  title: "Runs",
  description: "Manual and automated runs on one timeline.",
};

export default function ActivityLayout({ children }: LayoutProps<"/app/activity">) {
  return children;
}
