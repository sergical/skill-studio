(() => {
  function report(message) {
    observer.disconnect();
    clearTimeout(deadline);
    new Image().src = "/nightly-result?message=" + encodeURIComponent(message);
  }
  function inspect() {
    const row = Array.from(document.querySelectorAll("li")).find((item) =>
      item.innerText.includes("GitHub CLI (gh)"),
    );
    if (row && row.getClientRects().length) {
      const message = row.innerText.trim();
      report((message.includes("brew install gh") ? "PASS " : "FAIL ") + message);
    }
  }
  const observer = new MutationObserver(inspect);
  const deadline = setTimeout(
    () => report("FAIL " + document.body.innerText.slice(0, 1200)),
    65000,
  );
  observer.observe(document.body, { childList: true, subtree: true, characterData: true });
  inspect();
})();
