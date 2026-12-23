for (const element of document.querySelectorAll("[data-text]")) {
  element.textContent = chrome.i18n.getMessage(element.dataset.text);
}
document.title = chrome.i18n.getMessage("title");
document.getElementById("origin").textContent = new URLSearchParams(location.search).get("origin");
for (const button of document.querySelectorAll("button")) {
  button.addEventListener("click", async () => {
    await chrome.runtime.sendMessage({ answer: button.id });
    window.close();
  });
}
// The browser ends an idle background script after 30 seconds, and the question with it.
setInterval(() => chrome.runtime.sendMessage({}), 20_000);
