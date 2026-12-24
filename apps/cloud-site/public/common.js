// Shared by the site and the docs: copying, and signing up.
for (const el of document.querySelectorAll("[data-origin]")) el.textContent = location.origin;
const said = document.querySelector(".said");
let hide;
function say(text) {
  said.textContent = text; said.classList.add("on");
  clearTimeout(hide); hide = setTimeout(() => said.classList.remove("on"), 3200);
}
async function copy(make, done) {
  try {
    // Safari only allows a copy that begins inside the click.
    if (window.ClipboardItem) await navigator.clipboard.write([new ClipboardItem({ "text/plain": make().then((t) => new Blob([t], { type: "text/plain" })) })]);
    else await navigator.clipboard.writeText(await make());
    say(done);
  } catch { say("Your browser blocked the copy. Select the text and copy it by hand."); }
}
for (const b of document.querySelectorAll("[data-copy]"))
  b.addEventListener("click", () => copy(async () => {
    const r = await fetch(b.dataset.copy);
    if (!r.ok) throw new Error(r.status);
    return r.text();
  }, "Copied. Paste it to your agent."));
for (const b of document.querySelectorAll("[data-copy-text]"))
  b.addEventListener("click", () => copy(async () => b.parentElement.querySelector("code").textContent, "Copied."));

for (const form of document.querySelectorAll(".signup"))
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const button = form.querySelector("button"), answer = form.querySelector(".answer");
    button.disabled = true; answer.textContent = "";
    try {
      const r = await fetch(form.action, { method: "POST", headers: { Accept: "application/json" }, body: new URLSearchParams(new FormData(form)) });
      const { message } = await r.json();
      answer.textContent = message;
      form.classList.toggle("done", r.ok);
      if (r.ok) form.querySelector("input").value = "";
    } catch { answer.textContent = "We couldn’t reach the sign-up. Nothing was saved. Try again in a minute."; }
    button.disabled = false;
  });
