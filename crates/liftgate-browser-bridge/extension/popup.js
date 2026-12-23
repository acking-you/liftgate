// Lists the gateways this browser is paired with, and lets the person end each pairing.

import { forget, pairings } from "./pairings.js";

for (const element of document.querySelectorAll("[data-text]")) {
  element.textContent = chrome.i18n.getMessage(element.dataset.text);
}
document.title = chrome.i18n.getMessage("popup_title");

const list = document.getElementById("gateways");

async function show() {
  const origins = (await pairings()).map(([origin]) => origin);
  document.getElementById("empty").hidden = origins.length > 0;
  list.replaceChildren(
    ...origins.map((origin) => {
      const name = document.createElement("span");
      name.className = "origin";
      name.textContent = origin;
      const button = document.createElement("button");
      button.textContent = chrome.i18n.getMessage("revoke");
      button.addEventListener("click", () => forget(origin).then(show));
      const item = document.createElement("li");
      item.append(name, button);
      return item;
    }),
  );
}

show();
