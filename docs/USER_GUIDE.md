# Panduan Pengguna FileOps

## Ringkasan
**FileOps** menggantikan operasi bawaan **Copy, Cut, Paste, dan Delete** di Windows Explorer dengan engine I/O paralel berkecepatan tinggi, pemulihan crash berbasis SQLite WAL, dan antarmuka modern yang ringan.

## Penggunaan Sehari-hari
- **Pintasan Keyboard di Explorer & Desktop**:
  - `Ctrl+C`: Salin item terpilih melalui clipboard standar (`CF_HDROP`).
  - `Ctrl+X`: Potong item terpilih (`Preferred DropEffect = Move`).
  - `Ctrl+V`: Tempel melalui `FileOpsService` (rename atomik O(1) bila volume sama, atau salin+verifikasi+hapus bila lintas drive).
  - `Delete`: Pindahkan ke Recycle Bin (format `$R/$I` v2 resmi, dapat di-restore dari Recycle Bin Explorer).
  - `Shift+Delete`: Hapus permanen berkecepatan tinggi (`FILE_DISPOSITION_POSIX_SEMANTICS`).
- **Menu Konteks**: Klik kanan berkas/folder di Windows 11 maupun Windows 10 ("Show more options") dan pilih **FileOps**.
- **Antrean, Riwayat & Undo/Redo**: Buka jendela FileOps dari ikon tray sistem untuk menjeda/melanjutkan antrean, mencari riwayat, atau menekan **Urungkan** (`Undo`).

## Pengaturan & Keamanan
- **Mode Performa**: `Otomatis` (kalibrasi adaptif NVMe/SSD/HDD/SMB), `Hemat`, atau `Maksimum`.
- **Verifikasi BLAKE3**: Nonaktif secara default demi kecepatan maksimum; aktifkan di Pengaturan jika ingin verifikasi integritas streaming.
- **Jeda Integrasi (Kill Switch)**: Mengembalikan seluruh aksi Explorer ke perilaku bawaan Windows seketika tanpa perlu uninstall.
- **Tips Optimasi**: Jika Anda menggunakan **Dev Drive (ReFS)** di Windows 11, FileOps dapat memanfaatkan block cloning (`FSCTL_DUPLICATE_EXTENTS_TO_FILE`) dan bekerja optimal bersama Defender Performance Mode tanpa menonaktifkan perlindungan antivirus.

## Instalasi & Uninstalasi
- **Instalasi silent**: `FileOps-Setup-0.1.2-x64.exe /S`
- **Uninstalasi penuh**: Gunakan *Apps & Features* atau `Uninstall.exe /S` untuk memulihkan 100% menu konteks, pintasan, dan UI Explorer bawaan.
