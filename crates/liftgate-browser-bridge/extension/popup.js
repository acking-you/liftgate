// Lists the gateways this browser is paired with, and lets the person end each pairing.

for (const element of document.querySelectorAll("[data-text]")) {
  element.textContent = chrome.i18n.getMessage(element.dataset.text);
}
document.title = chrome.i18n.getMessage("popup_title");

const list = document.getElementById("gateways");

async function show() {
  const { gateways = {} } = await chrome.storage.local.get("gateways");
  const origins = Object.keys(gateways);
  document.getElementById("empty").hidden = origins.length > 0;
  list.replaceChildren(
    ...origins.map((origin) => {
      const name = document.createElement("span");
      name.className = "origin";
      name.textContent = origin;
      const button = document.createElement("button");
      button.textContent = chrome.i18n.getMessage("revoke");
      button.addEventListener("click", () => revoke(origin));
      const item = document.createElement("li");
      item.append(name, button);
      return item;
    }),
  );
}

// The gateway then gets a 401 on its next request and the extension stops asking it for jobs.
async function revoke(origin) {
  const { gateways = {} } = await chrome.storage.local.get("gateways");
  delete gateways[origin];
  await chrome.storage.local.set({ gateways });
  await show();
}

show();
