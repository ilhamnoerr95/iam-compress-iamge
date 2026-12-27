// ===== WORKBENCH 3: IMAGES -> PDF =====
// Loaded after the main script in index.html; uses its global formatBytes().
(() => {
  const MAX_IMAGES = 100;
  const MAX_TOTAL_BYTES = 50 * 1024 * 1024;
  const ALLOWED = /\.(jpe?g|png)$/i;

  const fileInput = document.getElementById("imgPdfFileInput");
  const dropZone = document.getElementById("imgPdfDropZone");
  const layoutSelect = document.getElementById("imgPdfLayoutSelect");
  const convertBtn = document.getElementById("imgPdfConvertBtn");
  const loadingBanner = document.getElementById("imgPdfLoadingBanner");
  const errorBanner = document.getElementById("imgPdfErrorBanner");
  const emptyState = document.getElementById("imgPdfEmptyState");
  const summary = document.getElementById("imgPdfSummary");
  const summaryTitle = document.getElementById("imgPdfSummaryTitle");
  const summaryMeta = document.getElementById("imgPdfSummaryMeta");
  const list = document.getElementById("imgPdfList");
  const frame = document.getElementById("imgPdfFrame");
  const resultFooter = document.getElementById("imgPdfResultFooter");
  const resultNote = document.getElementById("imgPdfResultNote");
  const downloadLink = document.getElementById("imgPdfDownloadLink");

  // Each item: { file, url } where url is an object URL for the thumbnail.
  let items = [];
  let pdfUrl = null;
  let busy = false;

  function showError(msg) {
    errorBanner.textContent = msg;
    errorBanner.hidden = false;
  }

  function clearError() {
    errorBanner.textContent = "";
    errorBanner.hidden = true;
  }

  function totalBytes() {
    return items.reduce((sum, it) => sum + it.file.size, 0);
  }

  function clearResult() {
    if (pdfUrl) {
      URL.revokeObjectURL(pdfUrl);
      pdfUrl = null;
    }
    frame.hidden = true;
    frame.removeAttribute("src");
    resultFooter.hidden = true;
  }

  function actionButton(text, label, disabled, onClick) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "btn-secondary";
    btn.textContent = text;
    btn.setAttribute("aria-label", label);
    btn.disabled = disabled;
    btn.addEventListener("click", onClick);
    return btn;
  }

  function move(from, to, focusText) {
    const [it] = items.splice(from, 1);
    items.splice(to, 0, it);
    clearResult();
    render();
    // Keep keyboard focus on the same control of the moved item.
    const row = list.children[to];
    const btn = row?.querySelector(`[data-action="${focusText}"]`);
    const other = row?.querySelector(`[data-action="${focusText === "up" ? "down" : "up"}"]`);
    (btn && !btn.disabled ? btn : other)?.focus();
  }

  function remove(index) {
    URL.revokeObjectURL(items[index].url);
    items.splice(index, 1);
    clearResult();
    render();
    const next = list.children[Math.min(index, items.length - 1)];
    (next?.querySelector('[data-action="remove"]') || dropZone).focus();
  }

  function render() {
    list.innerHTML = "";
    items.forEach((it, i) => {
      const li = document.createElement("li");
      li.className = "img-item";

      const num = document.createElement("span");
      num.className = "img-item-num";
      num.textContent = String(i + 1);

      const img = document.createElement("img");
      img.src = it.url;
      img.alt = "";
      img.width = 56;
      img.height = 56;

      const info = document.createElement("div");
      info.style.minWidth = "0";
      const name = document.createElement("div");
      name.className = "img-item-name";
      name.textContent = it.file.name;
      name.title = it.file.name;
      const size = document.createElement("div");
      size.className = "field-hint";
      size.textContent = formatBytes(it.file.size);
      info.append(name, size);

      const actions = document.createElement("div");
      actions.className = "img-item-actions";
      const up = actionButton("Naik", "Pindah " + it.file.name + " ke atas", i === 0, () => move(i, i - 1, "up"));
      up.dataset.action = "up";
      const down = actionButton("Turun", "Pindah " + it.file.name + " ke bawah", i === items.length - 1, () => move(i, i + 1, "down"));
      down.dataset.action = "down";
      const del = actionButton("Hapus", "Hapus " + it.file.name + " dari daftar", false, () => remove(i));
      del.dataset.action = "remove";
      actions.append(up, down, del);

      li.append(num, img, info, actions);
      list.appendChild(li);
    });

    const hasItems = items.length > 0;
    emptyState.hidden = hasItems;
    summary.hidden = !hasItems;
    list.hidden = !hasItems;
    convertBtn.disabled = !hasItems || busy;
    if (hasItems) {
      summaryTitle.textContent = items.length + " gambar, jadi " + items.length + " halaman PDF";
      summaryMeta.textContent = "Total " + formatBytes(totalBytes()) + ". Atur urutan dengan tombol Naik/Turun.";
    }
  }

  function addFiles(fileList) {
    clearError();
    const files = Array.from(fileList || []);
    const rejected = files.filter((f) => !ALLOWED.test(f.name));
    let accepted = files.filter((f) => ALLOWED.test(f.name));

    const room = MAX_IMAGES - items.length;
    const messages = [];
    if (rejected.length) {
      messages.push(rejected.length + " file dilewati karena bukan JPG/JPEG/PNG: " + rejected.map((f) => f.name).join(", ") + ".");
    }
    if (accepted.length > room) {
      messages.push("Maksimal " + MAX_IMAGES + " gambar, " + (accepted.length - room) + " gambar tidak ditambahkan.");
      accepted = accepted.slice(0, Math.max(0, room));
    }

    if (accepted.length) {
      clearResult();
      accepted.forEach((file) => items.push({ file, url: URL.createObjectURL(file) }));
    }
    if (totalBytes() > MAX_TOTAL_BYTES) {
      messages.push("Total ukuran " + formatBytes(totalBytes()) + " melebihi batas 50 MB. Hapus beberapa gambar dulu.");
    }
    if (messages.length) showError(messages.join(" "));
    render();
  }

  async function convert() {
    if (!items.length) {
      showError("Pilih minimal 1 gambar terlebih dahulu.");
      return;
    }
    if (totalBytes() > MAX_TOTAL_BYTES) {
      showError("Total ukuran " + formatBytes(totalBytes()) + " melebihi batas 50 MB. Hapus beberapa gambar dulu.");
      return;
    }

    clearError();
    clearResult();
    busy = true;
    convertBtn.disabled = true;
    loadingBanner.hidden = false;

    try {
      const params = new URLSearchParams({
        layout: layoutSelect.value,
        sizes: items.map((it) => it.file.size).join(",")
      });
      const res = await fetch("/api/images-to-pdf?" + params.toString(), {
        method: "POST",
        body: new Blob(items.map((it) => it.file))
      });
      if (!res.ok) {
        const errText = await res.text();
        throw new Error(errText || "Gagal membuat PDF.");
      }

      const blob = await res.blob();
      const pages = res.headers.get("X-Page-Count") || String(items.length);
      pdfUrl = URL.createObjectURL(blob);
      frame.src = pdfUrl;
      frame.hidden = false;

      const baseName = items[0].file.name.replace(/\.[^.]+$/, "");
      downloadLink.href = pdfUrl;
      downloadLink.download = baseName + (items.length > 1 ? "-gabungan" : "") + "-imgkit.pdf";
      resultNote.textContent = "PDF " + pages + " halaman siap diunduh (" + formatBytes(blob.size) + ").";
      resultFooter.hidden = false;
    } catch (err) {
      showError(err.message || "Terjadi kesalahan saat membuat PDF.");
    } finally {
      busy = false;
      loadingBanner.hidden = true;
      convertBtn.disabled = items.length === 0;
    }
  }

  fileInput.addEventListener("change", () => {
    addFiles(fileInput.files);
    fileInput.value = "";
  });
  dropZone.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      fileInput.click();
    }
  });
  dropZone.addEventListener("dragover", (e) => {
    e.preventDefault();
    dropZone.classList.add("drag-active");
  });
  dropZone.addEventListener("dragleave", () => dropZone.classList.remove("drag-active"));
  dropZone.addEventListener("drop", (e) => {
    e.preventDefault();
    dropZone.classList.remove("drag-active");
    addFiles(e.dataTransfer.files);
  });
  layoutSelect.addEventListener("change", clearResult);
  convertBtn.addEventListener("click", convert);

  window.resetImgPdfTool = () => {
    clearError();
    clearResult();
    items.forEach((it) => URL.revokeObjectURL(it.url));
    items = [];
    layoutSelect.value = "a4";
    fileInput.value = "";
    render();
  };
})();
