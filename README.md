# RoboTransfer
**A smarter, faster and secure way to copy and move files on Windows.**

RoboTransfer is a modern Windows file transfer utility powered by Microsoft's native **Robocopy** engine. Designed to bring advanced file transfer capabilities to everyday Windows users, RoboTransfer combines Robocopy's reliability and performance with a clean, native-looking Windows 11 interface. Forget command-line operations and complicated Robocopy parameters. Copy, move, monitor, verify, and manage your file transfers through an intuitive graphical interface integrated into Windows File Explorer. Know that your files arrived intact, not just that the copy operation finished.

![Descrizione immagine](RoboTransfe_splash.jpg)

## ✨ Key Features

### 📁 Windows File Explorer Integration
- RoboTransfer integrates directly into the Windows File Explorer context menu.

### 🚀 Robocopy-Powered Transfers
- Uses the native Windows Robocopy engine.
- Multithreaded transfers (16 threads by default).
- Configurable transfer settings.
- Efficient handling of files and folders.
- Supports copying files and entire directory structures.

### 📊 Real-Time Transfer Monitoring
- Live progress bar and completion percentage.
- Current transfer speed.
- Estimated remaining time.
- Real-time speed graph showing the last 60 seconds.
- Currently processing file information.
- Pause and resume transfers at any time.

### 🔐 BLAKE3 Checksum Verification
- Optional post-transfer integrity verification.
- BLAKE3 hashing of source and destination files.
- Parallel checksum processing.
- Automatic detection and logging of files that fail verification.

### 🛡️ Safe File Moving
Moving/cut files should never put your data at risk.
RoboTransfer uses a safety-first approach:
1. Files are copied to the destination using Robocopy.
2. The destination files are verified when checksum verification is enabled.
3. Source files are deleted only after a successful transfer and verification.
4. If verification fails, the original files remain untouched.

Available actions include:
- Copy with RoboTransfer.
- Cut with RoboTransfer.
- Paste with RoboTransfer.
- Ctrl+C + Paste with RoboTransfer.
- Support for files, folders, and drives.

### ⚙️ Advanced Transfer Controls
- Pause and resume.
- Cancel transfers.
- Handle existing files with overwrite, skip, or cancel options.
- Configurable multithreading.
- Configurable retry attempts and wait intervals.
- Optional unbuffered I/O.
- Configurable checksum verification threads.
- Persistent user settings.

### 📝 Detailed Operation Logs
Every transfer generates its own report, alongside the original Robocopy log (deleted after 7 days).
Logs are stored locally in:
`%LOCALAPPDATA%\RoboTransfer\logs\`

### 🌗 Modern Windows Interface
- Compact Windows 11-inspired interface.
- Automatic Windows light and dark theme support.
- Rounded corners and native-looking visual elements.
- Transfer speed visualization.
- No unnecessary interface clutter.

## 🖥️ Getting Started

### Requirements
- Windows 11.
- Microsoft Robocopy (included with Windows).
- No administrator privileges required for installation.

### Installation
- Download the latest version from the releases.
- Install the RoboTransfer-Setup-x.x.x.exe file.
- Use the Windows context menu to copy, cut/move, or paste (You can use also Ctrl+C to copy and context menu to paste files)
- The icon in the system tray allows you to customize RoboTransfer.

### Uninstallation
- You can uninstall it via Windows, just like any other program.

## ⚠️ Current Limitations
RoboTransfer is actively developed and has some known limitations:
- It does not currently replace the native Windows keyboard `Ctrl+C` / `Ctrl+V` transfer mechanism. Dedicated Explorer context menu commands are used instead.
- Windows 11 may display the commands under **Show more options**.
- NTFS ACLs, file ownership, and Alternate Data Streams (ADS) are not copied.
- Checksum verification covers file contents, not filesystem metadata.
- Copying an entire drive root as a source is not supported.
- The executable is currently not digitally signed.

## 📌 Project Status
RoboTransfer is an independent open-source project developed to make Robocopy's powerful file transfer capabilities accessible through a modern Windows interface.
The goal is simple: **make advanced file transfers as easy as everyday copy and paste.**
Contributions, suggestions, bug reports, and feedback are welcome.
*Powered by Microsoft Robocopy. Built in Rust for Windows.*
