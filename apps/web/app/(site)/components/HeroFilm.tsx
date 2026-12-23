"use client";

import { useRef, useState } from "react";
import { playFilm } from "../../lib/film-playback";

// The product film (v7, 2:56, narrated) — served from the same public S3
// master the README links, so the site carries no 16MB binary and the
// video costs no bandwidth until someone presses play (it has narration,
// so muted autoplay would waste it). The cover is our own: a designed
// still that hands off to native controls on the first click.
const SRC =
  "https://fluidbox-oss-assets.s3.us-east-1.amazonaws.com/demo-film/v7/fluidbox-demo.mp4";

export function HeroFilm() {
  const ref = useRef<HTMLVideoElement>(null);
  const [status, setStatus] = useState<"ready" | "loading" | "playing" | "failed">("ready");
  const attempt = useRef(0);
  const play = async () => {
    if (!ref.current || status === "loading") return;
    const sequence = ++attempt.current;
    setStatus("loading");
    const playing = await playFilm(ref.current, status === "failed");
    if (sequence === attempt.current) setStatus(playing ? "playing" : "failed");
  };
  const fail = () => {
    if (status !== "loading" && status !== "playing") return;
    attempt.current += 1;
    setStatus("failed");
  };

  return (
    <figure id="try-it" className="st-window st-film" aria-label="The fluidbox product film">
      <div className="st-window-head" aria-hidden>
        <span className="st-dots">
          <i />
          <i />
          <i />
        </span>
        <span className="st-window-title">
          the product film — one incident, governed end to end
        </span>
      </div>
      <div className="st-film-body">
        <video
          ref={ref}
          src={SRC}
          preload="none"
          playsInline
          controls={status === "playing"}
          onEnded={() => setStatus("ready")}
          onError={fail}
        />
        {status !== "playing" && (
          <button
            type="button"
            className="st-film-cover"
            onClick={() => void play()}
            aria-disabled={status === "loading"}
            aria-label={status === "failed" ? "Retry the product film" : "Play the product film — 2 minutes 56 seconds, narrated"}
          >
            <span className="st-film-play" aria-hidden>
              <svg viewBox="0 0 24 24" fill="currentColor">
                <path d="M8 5.5v13l11-6.5-11-6.5Z" />
              </svg>
            </span>
            <span className="st-film-cap">
              {status === "loading" ? "Loading film…" : status === "failed" ? "Retry the film" : "Watch the product film"}
            </span>
            <span className="st-film-len">
              2:56 · narrated · from agent definition to delivered pull request
            </span>
          </button>
        )}
      </div>
      {status === "failed" && <p className="st-film-error" role="alert">The film could not play. Try again.</p>}
    </figure>
  );
}
