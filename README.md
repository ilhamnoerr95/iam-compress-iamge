# ImgKit

Aplikasi utilitas lokal berbasis Rust dan antarmuka web untuk mengolah gambar serta mengonversi dokumen **PDF ↔ Excel** dan **PDF ↔ Word** secara offline di perangkat Anda (tanpa unggah ke server eksternal).

---

## Fitur Utama

### 1. Olah & Kompresi Gambar
- **Skala Ukuran Fleksibel**: Ubah ukuran gambar dari **1% hingga 200%** menggunakan slider, input angka, atau preset cepat (`25%`, `50%`, `75%`, `100%`).
- **Konversi Format Output**: Mendukung konversi ke **PNG**, **WebP**, **JPG/JPEG** (dengan pengaturan kualitas kompresi 1%–100%), **BMP**, dan **GIF**.
- **Hapus & Ganti Background**:
  - **Mode Penghapusan**: `Edge Flood-fill` (dari tepi gambar untuk menjaga warna bagian dalam objek) atau `Global` (menghapus warna target di seluruh gambar).
  - **Deteksi & Pemilihan Warna Target**: Deteksi warna otomatis, pemilih warna manual (*color picker*), atau **Pipet Gambar** (*eyedropper*) langsung pada pratinjau gambar asli.
  - **Pengaturan Detail**: Toleransi warna (`1%–100%`) dan penghalusan tepi anti-halo (*feathering* `0–10`).
  - **Ganti Latar Belakang**: Transparan, preset warna (Putih, Merah, Biru), atau warna kustom.
- **Pratinjau Side-by-Side**: Perbandingan langsung gambar asli dan hasil proses beserta informasi dimensi dan penghematan ukuran file.

### 2. Konversi Dokumen (PDF ↔ Excel & PDF ↔ Word)
- **PDF → Excel (`.xlsx`)**:
  - Mengekstrak teks/tabel dari file PDF berbasis teks menjadi file `.xlsx`.
  - Opsi memisahkan setiap halaman ke sheet terpisah atau menggabungkan seluruh halaman menjadi 1 sheet (`PDF_Data`), dengan pemformatan numerik otomatis.
- **Excel / CSV → PDF**:
  - Mengonversi `.xlsx`, `.xls`, `.xlsm`, `.ods`, dan `.csv` menjadi file PDF.
  - Pengaturan orientasi halaman: **Otomatis**, **Portrait (A4)**, atau **Landscape (A4)**.
- **Word (`.docx`) → PDF**:
  - Mengonversi dokumen `.docx` menjadi PDF dengan mempertahankan heading, format tebal/miring/garis bawah/warna, daftar bullet/bernomor, tabel, gambar tertanam, dan penjajaran paragraf.
  - Pengaturan orientasi halaman: **Otomatis** (mengikuti dokumen), **Portrait (A4)**, atau **Landscape (A4)**.
- **PDF → Word (`.docx`)**:
  - Mengekstrak teks, heading, gaya tebal/miring, dan tabel dari PDF berbasis teks menjadi dokumen `.docx` yang dapat diedit.
  - Opsi penggabungan baris paragraf otomatis dan pemisah halaman (*Page Break*).
- **Pratinjau Dokumen**: Menampilkan ringkasan dokumen serta pratinjau tabel, isi dokumen Word, atau pratinjau PDF langsung di browser sebelum diunduh.

### 3. Gabung Gambar ke PDF (JPG / JPEG / PNG → PDF)
- Pilih 1 atau lebih gambar (maks. 100 gambar, total 50 MB). Semua gambar digabung menjadi **1 file PDF**, 1 gambar per halaman.
- Atur urutan halaman dengan tombol **Naik** / **Turun**, atau hapus gambar dari daftar.
- Ukuran halaman: **A4** (tegak/mendatar otomatis mengikuti gambar, margin 1 cm) atau **Sesuai ukuran gambar**.
- JPG/JPEG disematkan apa adanya tanpa kompresi ulang (kualitas utuh). PNG transparan tetap transparan. Rotasi EXIF dari kamera HP ikut diterapkan.

---

## Teknologi & Dependensi

- **Bahasa**: Rust (Edition 2021)
- **Server HTTP Lokal**: `tiny_http` (batas unggah maks. 50 MB per permintaan)
- **Pemrosesan Gambar**: `image`
- **Pemrosesan Dokumen**: `calamine`, `lopdf`, `rust_xlsxwriter`, `quick-xml`, `zip`, `flate2` (kompresi gambar PNG di PDF)
- **Antarmuka Web**: HTML, CSS, dan JavaScript vanilla yang disematkan langsung ke binary (`src/index.html`, `src/img_pdf.js`)

---

## Cara Menjalankan

Pastikan [Rust & Cargo](https://www.rust-lang.org/tools/install) sudah terpasang, lalu jalankan perintah berikut di direktori proyek:

```bash
cargo run --release
```

Secara default, server akan berjalan di `http://127.0.0.1:8787` (atau port acak jika `8787` sedang digunakan) dan otomatis membuka browser.

Untuk menjalankan server tanpa membuka browser secara otomatis:

```bash
cargo run --release -- --no-open
```

---

## Struktur Proyek

```text
.
├── Cargo.toml
├── Cargo.lock
└── src/
    ├── main.rs        # HTTP server lokal, routing API (/api/process, /api/doc/convert, /api/images-to-pdf)
    ├── image_ops.rs   # Logika resize, konversi format, kompresi, & hapus/ganti background
    ├── doc_ops.rs       # Logika konversi PDF ↔ Excel dan pembuatan pratinjau
    ├── word_ops.rs      # Logika konversi Word (.docx) ↔ PDF
    ├── image_pdf_ops.rs # Gabung beberapa gambar JPG/PNG menjadi 1 PDF
    ├── watermark_ops.rs # Watermark teks & grayscale
    ├── img_pdf.js       # UI tab "Gambar → PDF"
    └── index.html       # Antarmuka web single-page (SPA)
```

---

## Lisensi & Hak Cipta

Copyright © 2026 **ilhamnrachman**. All rights reserved.
