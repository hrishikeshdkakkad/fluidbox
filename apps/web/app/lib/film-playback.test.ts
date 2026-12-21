import { expect, it, vi } from "vitest";
import { playFilm } from "./film-playback";

it("handles media rejection and reloads the source before retrying playback", async () => {
  const media = {
    load: vi.fn(),
    play: vi.fn().mockRejectedValueOnce(new Error("video unavailable")).mockResolvedValueOnce(undefined),
  };
  await expect(playFilm(media, false)).resolves.toBe(false);
  expect(media.load).not.toHaveBeenCalled();
  await expect(playFilm(media, true)).resolves.toBe(true);
  expect(media.load).toHaveBeenCalledTimes(1);
  expect(media.load.mock.invocationCallOrder[0]).toBeLessThan(media.play.mock.invocationCallOrder[1]);
});
