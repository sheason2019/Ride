// Zero-build ESM entry. The shell's L2 wrapper imports this module and
// calls mount(container, sdk); sdk is injected (same surface as
// @ride/sdk's RideModuleSdk). Return a cleanup function for unmount.
export function mount(container, sdk) {
  container.replaceChildren();

  const heading = document.createElement("h2");
  heading.textContent = "Example ESM UI";
  const note = document.createElement("p");
  note.textContent = "This bundle needs no build step and no WASM.";
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = "Save greeting";
  button.addEventListener("click", () => {
    void sdk.storage
      .set("greeting", "hello from esm-ui")
      .then(() => sdk.ui.toast("saved to module storage"));
  });

  container.append(heading, note, button);
  return () => container.replaceChildren();
}
