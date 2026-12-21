/** Calling play directly retains the user's activation on the first click and retry. */
export async function playFilm(media: Pick<HTMLVideoElement, "load" | "play">, retry: boolean) {
  try {
    if (retry) media.load();
    await media.play();
    return true;
  } catch {
    return false;
  }
}
