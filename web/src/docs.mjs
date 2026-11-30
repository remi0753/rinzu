import { highlightExample } from "./editor.mjs";

const repository = "https://github.com/remi0753/rinzu/blob/main/";
const firstTopic = "docs/language/syntax.md";

export function setupDocumentation() {
  const toggle = document.querySelector("#toggle-docs");
  const panel = document.querySelector("#docs-panel");
  const close = document.querySelector("#close-docs");
  const topics = document.querySelector("#doc-topic");
  const content = document.querySelector("#doc-content");
  let pages;
  let activeTopic;
  let loading = false;

  function showTopic(path, fragment = "") {
    if (activeTopic !== path) {
      activeTopic = path;
      topics.value = path;
      content.innerHTML = pages.get(path).html;
      for (const link of content.querySelectorAll("a[href]")) {
        const url = new URL(link.getAttribute("href"), repository + path);
        const target = url.href.startsWith(repository)
          ? url.href.slice(repository.length).split(/[?#]/, 1)[0]
          : "";
        link.href = url.href;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        if (pages.has(target)) {
          link.addEventListener("click", (event) => {
            if (
              event.metaKey ||
              event.ctrlKey ||
              event.shiftKey ||
              event.altKey
            )
              return;
            event.preventDefault();
            showTopic(target, url.hash);
            content.focus({ preventScroll: true });
          });
        }
      }
      for (const code of content.querySelectorAll(
        "code.language-rinzu, code.language-rinzu-test",
      )) {
        highlightExample(code).catch(() => {});
      }
    }
    const heading =
      fragment &&
      document.getElementById(`doc-${decodeURIComponent(fragment.slice(1))}`);
    content.scrollTop = heading
      ? heading.getBoundingClientRect().top -
        content.getBoundingClientRect().top +
        content.scrollTop
      : 0;
  }

  async function loadTopics() {
    loading = true;
    content.textContent = "Loading documentation…";
    content.setAttribute("aria-busy", "true");
    try {
      const response = await fetch(
        new URL("../documentation.json", import.meta.url),
      );
      if (!response.ok) throw new Error();
      const sections = await response.json();
      pages = new Map();
      topics.replaceChildren();
      for (const { title, documents } of sections) {
        const group = document.createElement("optgroup");
        group.label = title;
        for (const page of documents) {
          pages.set(page.path, page);
          group.append(new Option(page.title, page.path));
        }
        topics.append(group);
      }
      showTopic(firstTopic);
      topics.disabled = false;
    } catch {
      pages = undefined;
      activeTopic = undefined;
      content.textContent =
        "Could not load the documentation. Reopen Docs to retry.";
    } finally {
      content.removeAttribute("aria-busy");
      loading = false;
    }
  }

  function setOpen(open) {
    panel.hidden = !open;
    toggle.setAttribute("aria-expanded", String(open));
    if (open) {
      if (!pages && !loading) void loadTopics();
      close.focus({ preventScroll: true });
      if (matchMedia("(max-width: 56rem)").matches) {
        panel.scrollIntoView({ block: "start" });
      }
    } else {
      toggle.focus();
    }
  }

  toggle.disabled = false;
  toggle.addEventListener("click", () => setOpen(panel.hidden));
  close.addEventListener("click", () => setOpen(false));
  panel.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && event.target !== topics) setOpen(false);
  });
  topics.addEventListener("change", () => showTopic(topics.value));
}
