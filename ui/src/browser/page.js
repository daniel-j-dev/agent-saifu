// Runs in every page of the agent's browser before the page's own scripts, in its main frame.
// It gives the agent a text outline of the page, performs clicks and typing, keeps the tools a
// site registers through WebMCP (navigator.modelContext) and notices WalletConnect links.
//
// The page can see and change all of this, so nothing here is trusted: what it reports is data
// for the agent, never permission for the wallet. Results are JSON strings, because the
// webviews hand back strings most reliably.
(() => {
  "use strict";
  if (window.__saifuAgent) return;

  const MAX_ITEMS = 400;
  const MAX_TEXT = 160;
  const WC_LINK = /wc:[0-9a-f]{64}@2\?[^\s"'<>]+/gi;

  const refs = new Map();
  const tools = new Map();
  const calls = new Map();
  const links = [];
  let nextCall = 1;

  const remember = (text) => {
    if (typeof text !== "string") return;
    for (const link of text.match(WC_LINK) || []) {
      const at = links.indexOf(link);
      if (at >= 0) links.splice(at, 1);
      links.unshift(link);
      if (links.length > 5) links.pop();
    }
  };

  // WebMCP: sites register their tools here when the browser has no modelContext of its own.
  const context = {
    registerTool(tool, options) {
      if (!tool || typeof tool.name !== "string") throw new TypeError("a tool needs a name");
      tools.set(tool.name, tool);
      const signal = options && options.signal;
      if (signal && typeof signal.addEventListener === "function") {
        signal.addEventListener("abort", () => {
          if (tools.get(tool.name) === tool) tools.delete(tool.name);
        });
      }
    },
    unregisterTool(name) {
      tools.delete(name);
    },
    provideContext(given) {
      tools.clear();
      for (const tool of (given && given.tools) || []) this.registerTool(tool);
    },
    clearContext() {
      tools.clear();
    },
  };
  for (const target of [navigator, document]) {
    if (!("modelContext" in target)) {
      try {
        Object.defineProperty(target, "modelContext", { value: context, configurable: false });
      } catch (e) {}
    }
  }

  // "Copy link" buttons of WalletConnect dialogs write the pairing link to the clipboard.
  try {
    const clipboard = navigator.clipboard;
    if (clipboard && clipboard.writeText) {
      const write = clipboard.writeText.bind(clipboard);
      clipboard.writeText = (text) => {
        remember(text);
        return write(text).catch(() => {});
      };
    }
  } catch (e) {}

  // Every element, also inside open shadow roots, where wallet dialogs usually live.
  function* walk(root) {
    const stack = [root];
    while (stack.length) {
      const node = stack.pop();
      const kids = [];
      if (node.shadowRoot) kids.push(...node.shadowRoot.children);
      if (node.children) kids.push(...node.children);
      if (node instanceof HTMLSlotElement) kids.push(...node.assignedElements());
      for (let i = kids.length - 1; i >= 0; i--) stack.push(kids[i]);
      if (node.nodeType === 1) yield node;
    }
  }

  const clean = (text, max = MAX_TEXT) => {
    const flat = String(text || "").replace(/\s+/g, " ").trim();
    return flat.length > max ? flat.slice(0, max) + "…" : flat;
  };

  const visible = (el) => {
    const box = el.getBoundingClientRect();
    if (box.width < 1 || box.height < 1) return false;
    const style = getComputedStyle(el);
    return style.visibility !== "hidden" && style.display !== "none" && Number(style.opacity) > 0.02;
  };

  const ROLES = new Set([
    "button", "link", "tab", "menuitem", "menuitemcheckbox", "menuitemradio", "checkbox", "radio",
    "switch", "option", "combobox", "textbox", "searchbox", "slider", "spinbutton", "treeitem",
  ]);

  const interactive = (el) => {
    const tag = el.tagName;
    if (tag === "A") return el.hasAttribute("href");
    if (tag === "BUTTON" || tag === "SELECT" || tag === "TEXTAREA" || tag === "SUMMARY") return true;
    if (tag === "INPUT") return el.type !== "hidden";
    if (el.isContentEditable && !(el.parentElement && el.parentElement.isContentEditable)) return true;
    const role = el.getAttribute("role");
    if (role && ROLES.has(role)) return true;
    if (el.hasAttribute("onclick")) return true;
    const tab = el.getAttribute("tabindex");
    if (tab !== null && Number(tab) >= 0 && el.textContent.trim()) return true;
    // Many apps draw buttons as plain elements; the pointer cursor gives them away.
    if (el.textContent.trim() || el.getAttribute("aria-label")) {
      const parent = el.parentElement;
      return (
        getComputedStyle(el).cursor === "pointer" &&
        !(parent && getComputedStyle(parent).cursor === "pointer")
      );
    }
    return false;
  };

  const name = (el) => {
    const label = el.getAttribute("aria-label") || el.getAttribute("title") || el.getAttribute("alt");
    if (label) return clean(label);
    if (el.labels && el.labels.length) return clean(el.labels[0].textContent);
    if (el.tagName === "INPUT" && ["button", "submit", "reset"].includes(el.type)) return clean(el.value);
    // A select's text is its options, which are listed separately.
    if (el.tagName === "SELECT") return "";
    const img = el.querySelector && el.querySelector("img[alt]");
    const text = clean(el.innerText || el.textContent);
    return text || (img ? clean(img.alt) : "");
  };

  const kind = (el) => {
    const role = el.getAttribute("role");
    if (role) return role;
    switch (el.tagName) {
      case "A": return "link";
      case "BUTTON": case "SUMMARY": return "button";
      case "SELECT": return "select";
      case "TEXTAREA": return "textbox";
      case "INPUT": return ["button", "submit", "reset"].includes(el.type) ? "button" : `input[${el.type || "text"}]`;
      default: return el.isContentEditable ? "textbox" : "clickable";
    }
  };

  const describe = (el, ref) => {
    let line = `[${ref}] ${kind(el)}`;
    const label = name(el);
    if (label) line += ` "${label}"`;
    if (el.tagName === "INPUT" || el.tagName === "TEXTAREA") {
      if (el.type === "password") line += " (password: never typed into)";
      else if (el.type === "checkbox" || el.type === "radio") line += el.checked ? " checked" : " unchecked";
      else if (el.value) line += ` value="${clean(el.value, 80)}"`;
      if (el.placeholder) line += ` placeholder="${clean(el.placeholder, 60)}"`;
    }
    if (el.tagName === "SELECT") {
      const options = [...el.options].map((o) => (o.selected ? `*${clean(o.text, 40)}` : clean(o.text, 40)));
      line += ` options: ${options.slice(0, 15).join(" | ")}`;
    }
    if (el.tagName === "A") {
      const href = el.getAttribute("href") || "";
      if (href && !href.startsWith("javascript:")) line += ` -> ${clean(href, 100)}`;
    }
    if (el.disabled || el.getAttribute("aria-disabled") === "true") line += " (disabled)";
    if (el.getAttribute("aria-expanded")) line += ` expanded=${el.getAttribute("aria-expanded")}`;
    const box = el.getBoundingClientRect();
    if (box.bottom < 0) line += " (above)";
    else if (box.top > innerHeight) line += " (below)";
    return line;
  };

  // Text that is not part of a control: headings and short blocks, for context.
  const textOf = (el) => {
    if (/^H[1-6]$/.test(el.tagName)) return `${"#".repeat(Number(el.tagName[1]))} ${clean(el.innerText)}`;
    if (!["P", "LI", "TD", "TH", "SPAN", "DIV", "LABEL", "DT", "DD", "STRONG", "SMALL"].includes(el.tagName)) return "";
    for (const child of el.children) {
      if (getComputedStyle(child).display !== "inline") return "";
    }
    return clean(el.innerText);
  };

  function outline() {
    refs.clear();
    const lines = [];
    const dialogs = [];
    let count = 0;
    let lastText = "";
    let inside = null;
    for (const el of walk(document.documentElement)) {
      if (count >= MAX_ITEMS) break;
      if (["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "SVG", "HEAD"].includes(el.tagName.toUpperCase())) continue;
      if (inside && inside.contains(el)) continue;
      inside = null;
      if (!visible(el)) continue;
      const role = el.getAttribute("role");
      if (el.tagName === "DIALOG" || role === "dialog" || role === "alertdialog" || el.getAttribute("aria-modal") === "true") {
        dialogs.push(clean(el.getAttribute("aria-label") || name(el), 60));
      }
      if (interactive(el)) {
        const ref = refs.size + 1;
        refs.set(ref, el);
        lines.push(describe(el, ref));
        count++;
        // A control's own text is in its line already.
        inside = el;
        continue;
      }
      const text = textOf(el);
      if (text && text !== lastText) {
        lines.push(text);
        lastText = text;
        count++;
      }
    }
    for (const link of document.body ? document.body.innerText.match(WC_LINK) || [] : []) remember(link);
    return {
      url: location.href,
      title: document.title,
      dialogs,
      outline: lines.join("\n"),
      truncated: count >= MAX_ITEMS,
      site_tools: [...tools.keys()],
      scroll: { y: Math.round(scrollY), height: document.documentElement.scrollHeight, view: innerHeight },
    };
  }

  const element = (ref) => {
    const el = refs.get(Number(ref));
    if (!el || !el.isConnected) throw new Error(`no element [${ref}] on the page now; read the page again`);
    return el;
  };

  const point = (el) => {
    el.scrollIntoView({ block: "center", inline: "center" });
    const box = el.getBoundingClientRect();
    return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
  };

  function click(ref) {
    const el = element(ref);
    const { x, y } = point(el);
    const root = el.getRootNode();
    const top = root.elementFromPoint ? root.elementFromPoint(x, y) : document.elementFromPoint(x, y);
    // The innermost element under the pointer, as a real click would hit, if it belongs to this one.
    const target = top && el.contains(top) ? top : el;
    const common = { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, view: window, button: 0 };
    target.dispatchEvent(new PointerEvent("pointerover", { ...common, pointerType: "mouse", isPrimary: true }));
    target.dispatchEvent(new PointerEvent("pointerdown", { ...common, pointerType: "mouse", isPrimary: true, buttons: 1 }));
    target.dispatchEvent(new MouseEvent("mousedown", { ...common, buttons: 1 }));
    if (typeof el.focus === "function") el.focus({ preventScroll: true });
    target.dispatchEvent(new PointerEvent("pointerup", { ...common, pointerType: "mouse", isPrimary: true }));
    target.dispatchEvent(new MouseEvent("mouseup", common));
    target.dispatchEvent(new MouseEvent("click", common));
    return { done: `clicked [${ref}]` };
  }

  const setValue = (el, value) => {
    const proto = el.tagName === "TEXTAREA" ? HTMLTextAreaElement.prototype
      : el.tagName === "SELECT" ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    // Frameworks such as React watch the prototype's setter, not the property on the element.
    Object.getOwnPropertyDescriptor(proto, "value").set.call(el, value);
    el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
  };

  const key = (target, name) => {
    const codes = { Enter: 13, Escape: 27, Tab: 9, ArrowDown: 40, ArrowUp: 38, Backspace: 8 };
    const init = { key: name, code: name, keyCode: codes[name] || 0, which: codes[name] || 0, bubbles: true, cancelable: true, composed: true };
    target.dispatchEvent(new KeyboardEvent("keydown", init));
    target.dispatchEvent(new KeyboardEvent("keyup", init));
  };

  function type(ref, text, submit, clear) {
    const el = element(ref);
    if (el.type === "password") throw new Error("the agent never types into password fields");
    point(el);
    el.focus();
    if (el.isContentEditable) {
      if (clear !== false) document.execCommand("selectAll");
      document.execCommand("insertText", false, String(text));
    } else {
      const before = clear === false ? el.value : "";
      setValue(el, before + String(text));
    }
    if (submit) {
      key(el, "Enter");
      const form = el.form;
      if (form) form.requestSubmit ? form.requestSubmit() : form.submit();
    }
    return { done: `typed into [${ref}]${submit ? " and submitted" : ""}` };
  }

  function select(ref, wanted) {
    const el = element(ref);
    if (el.tagName !== "SELECT") return click(ref);
    const want = String(wanted).trim().toLowerCase();
    const option = [...el.options].find((o) => o.value.toLowerCase() === want || o.text.trim().toLowerCase() === want);
    if (!option) throw new Error(`[${ref}] has no option "${wanted}"`);
    setValue(el, option.value);
    return { done: `chose "${clean(option.text, 40)}" in [${ref}]` };
  }

  function scroll(direction, ref) {
    const target = ref ? element(ref) : null;
    const box = target || document.scrollingElement || document.documentElement;
    const page = (target ? target.clientHeight : innerHeight) * 0.8;
    const by = { up: -page, down: page }[direction];
    if (by !== undefined) box.scrollBy({ top: by, behavior: "instant" });
    else if (direction === "top") box.scrollTo({ top: 0, behavior: "instant" });
    else if (direction === "bottom") box.scrollTo({ top: box.scrollHeight, behavior: "instant" });
    else throw new Error("direction must be up, down, top or bottom");
    return { done: `scrolled ${direction}` };
  }

  function press(name) {
    const allowed = ["Enter", "Escape", "Tab", "ArrowDown", "ArrowUp", "Backspace"];
    if (!allowed.includes(name)) throw new Error(`key must be one of ${allowed.join(", ")}`);
    key(document.activeElement || document.body, name);
    return { done: `pressed ${name}` };
  }

  function act(action) {
    switch (action.action) {
      case "click": return click(action.ref);
      case "type": return type(action.ref, action.text ?? "", action.submit, action.clear);
      case "select": return select(action.ref, action.value ?? "");
      case "scroll": return scroll(action.direction || "down", action.ref);
      case "key": return press(action.key);
      case "back": history.back(); return { done: "went back" };
      default: throw new Error("action must be click, type, select, scroll, key or back");
    }
  }

  function siteTools() {
    return [...tools.values()].map((t) => ({
      name: t.name,
      title: t.title || "",
      description: clean(t.description, 1200),
      input_schema: t.inputSchema || { type: "object", properties: {} },
      read_only: Boolean(t.annotations && t.annotations.readOnlyHint),
    }));
  }

  const textOfResult = (result) => {
    try {
      const parts = (result && result.content) || [];
      const text = parts.filter((p) => p && p.type === "text").map((p) => p.text).join("\n");
      return text || JSON.stringify(result ?? null);
    } catch (e) {
      return String(result);
    }
  };

  function callTool(toolName, args) {
    const tool = tools.get(toolName);
    if (!tool) throw new Error(`the site has no tool "${toolName}" now; list them again`);
    const run = tool.execute || tool.handler || tool.run;
    if (typeof run !== "function") throw new Error(`"${toolName}" cannot be called`);
    const id = nextCall++;
    const entry = { done: false };
    calls.set(id, entry);
    const client = { requestUserInteraction: async (callback) => callback() };
    Promise.resolve()
      .then(() => run.call(tool, args || {}, client))
      .then(
        (result) => {
          const text = textOfResult(result);
          remember(text);
          Object.assign(entry, { done: true, ok: !(result && result.isError), text });
        },
        (error) => Object.assign(entry, { done: true, ok: false, text: String((error && error.message) || error) }),
      );
    return { call_id: id };
  }

  function result(id) {
    const entry = calls.get(Number(id));
    if (!entry) throw new Error(`no site tool call ${id}`);
    if (!entry.done) return { call_id: Number(id), status: "pending" };
    calls.delete(Number(id));
    return { call_id: Number(id), status: entry.ok ? "done" : "failed", result: entry.text };
  }

  // WalletConnect links shown or copied on the page, newest first.
  function walletConnect() {
    for (const el of walk(document.documentElement)) {
      for (const attr of el.attributes || []) if (attr.value.includes("wc:")) remember(attr.value);
      for (const prop of ["uri", "value", "data"]) {
        try {
          const v = el[prop];
          if (typeof v === "string" && v.includes("wc:")) remember(v);
        } catch (e) {}
      }
    }
    return { links: [...links] };
  }

  const answer = (work) => {
    try {
      return JSON.stringify({ ok: true, value: work() });
    } catch (e) {
      return JSON.stringify({ ok: false, error: String((e && e.message) || e) });
    }
  };

  const api = Object.freeze({
    outline: () => answer(outline),
    act: (action) => answer(() => act(action)),
    tools: () => answer(siteTools),
    call: (toolName, args) => answer(() => callTool(toolName, args)),
    result: (id) => answer(() => result(id)),
    walletConnect: () => answer(walletConnect),
    ready: () => answer(() => ({ state: document.readyState, url: location.href, title: document.title })),
  });
  Object.defineProperty(window, "__saifuAgent", { value: api, configurable: false, writable: false });
})();
