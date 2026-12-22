<p align="center">
  <img src="assets/header.svg" alt="beat-maker header" width="100%" />
</p>

<p align="center">
  <strong>SoundFont（.sf2）再生・3D ビジュアライザー・2 系統 AI 連携を備えた、ピュア Rust 製ループベース DAW</strong>
</p>

<p align="center">
  <a href="https://github.com/hirakawaxxx/beat-maker/actions/workflows/ci.yml"><img src="https://github.com/hirakawaxxx/beat-maker/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/hirakawaxxx/beat-maker/releases"><img src="https://img.shields.io/github/v/release/hirakawaxxx/beat-maker?style=flat-square&color=38BDF8&label=release" alt="Release" /></a>
  <img src="https://img.shields.io/badge/Rust-Edition%202024-E09F3E?style=flat-square&logo=rust&logoColor=white" alt="Rust Edition 2024" />
  <img src="https://img.shields.io/badge/GUI-iced%200.14%20%2B%20wgpu-38BDF8?style=flat-square" alt="GUI iced 0.14 + wgpu" />
  <img src="https://img.shields.io/badge/AI-MCP%20%2B%20Gemini%20API-34D399?style=flat-square" alt="AI MCP + Gemini API" />
  <img src="https://img.shields.io/badge/Platform-macOS%20%7C%20Linux%20%7C%20Windows-64748B?style=flat-square" alt="Platform macOS | Linux | Windows" />
  <img src="https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-9B6BFF?style=flat-square" alt="License MIT OR Apache-2.0" />
</p>

<p align="center">
  <a href="#主な機能">主な機能</a> ·
  <a href="#アーキテクチャ">アーキテクチャ</a> ·
  <a href="#クイックスタート">クイックスタート</a> ·
  <a href="#操作ガイド">操作ガイド</a> ·
  <a href="#ai-連携">AI 連携</a> ·
  <a href="#ワークスペース構成--開発コマンド">開発</a>
</p>

---

**beat-maker** は、Rust で構築されたデスクトップ向けループベース・ビートメーカーです。`iced 0.14` によるシャープなハードウェア風 UI、`wgpu` による 3D ビジュアライザー背景、`rustysynth` による SoundFont（`.sf2`）再生とゼロ設定の内蔵フォールバックシンセ、そして **内蔵 Gemini AI** と **外部 MCP サーバー** の 2 系統の AI 受け口を備えています。

<p align="center">
  <img src="assets/screenshot.png" alt="beat-maker desktop UI screenshot" width="100%" />
</p>

## 主な機能

| カテゴリ | 内容 |
| :--- | :--- |
| **ループライブラリ & 試聴** | カテゴリ絞り込み、`AI` フィルタ、単体試聴（`▶` / `■`）、タイムラインへのドラッグ＆ドロップ配置 |
| **タイムライン編集 & 3D 表示** | クリップ選択・ドラッグ移動、色＝カテゴリ一致制約、トラック追加、連続ルーラースクラブ、16 ステップ編集、左右ペインのリサイズ、`wgpu` 3D ビジュアライザー背景 |
| **リアルタイム音声エンジン** | `rustysynth` による `.sf2` サウンドフォント再生、ゼロ設定の内蔵フォールバックシンセ、`WAV` / `JSON` 書き出し |
| **2 系統の AI インターフェース** | **内蔵 Gemini AI**（動的モデル一覧取得・SSE ストリーミング・Function Calling）と **外部 MCP サーバー**（`beat-maker-mcp` / Stdio・13 ツール・`--project` ライブ同期） |

## アーキテクチャ

```mermaid
flowchart LR
    subgraph GUI["beat-maker-gui (iced 0.14 + wgpu)"]
        UI["Timeline / Loop Library / 16-Step Editor"]
        GAI["Built-in AI CHAT (Gemini SSE)"]
        AUDIO["cpal Audio Output"]
    end

    subgraph Agents["External Coding Agents"]
        EXT["Claude / Antigravity / Codex"]
    end

    subgraph MCP["beat-maker-mcp"]
        SRV["Stdio MCP Server (13 tools)"]
    end

    subgraph Core["beat-maker-core"]
        STATE["Pattern / Timeline / Commands"]
        SYNTH["rustysynth (.sf2) + Built-in Synth"]
        IO["WAV / JSON Export & Sync"]
    end

    PROJ[("project.json")]

    UI --> STATE
    GAI -->|"Function Calling"| STATE
    STATE --> SYNTH --> AUDIO
    EXT -->|"MCP Stdio"| SRV --> STATE
    STATE <-->|"--project live sync"| PROJ
    IO <--> PROJ
```

## クイックスタート

### 必要環境

- **Rust / Cargo**（Edition 2024）
- **Linux** の場合は、以下のシステムライブラリが必要です。

```bash
sudo apt install libasound2-dev pkg-config libxkbcommon-dev libwayland-dev libx11-dev
```

### GUI の起動

```bash
cargo run -p beat-maker-gui
```

プロジェクトファイルを指定して起動する場合（外部 MCP サーバーとライブ同期するときはこちら）:

```bash
cargo run -p beat-maker-gui -- --project path/to/project.json
```

### サウンドフォント（`.sf2`）の配置

ローカルの `soundfonts/` フォルダに `.sf2` ファイルを置くと、上部バーのプルダウンに自動表示されます。`soundfonts/` 配下の `.sf2` は `.gitignore` で除外されているため、リポジトリには含まれません。未配置のままでも内蔵フォールバックシンセで音が出ます。

## 操作ガイド

| 操作 | 動作 |
| :--- | :--- |
| `Space` | 再生／一時停止 |
| クリップ左クリック／ドラッグ | クリップの選択・移動 |
| ループライブラリからドラッグ（または空きマス左クリック） | 新規クリップ配置 |
| クリップ右クリック / `Backspace` / `Delete` | クリップ削除 |
| ルーラードラッグ | 再生位置の連続スクラブ |

## AI 連携

### 1. スタンドアロン内蔵 Gemini AI（Google AI Studio API キー）

右側 `AI CHAT` パネルの `[ KEY ]` ボタンから API キーとモデルを設定できます。動的モデル一覧取得・SSE ストリーミング・Function Calling に対応しており、設定ファイルはリポジトリ外の OS 標準設定パスへ権限 `0600` で保存されます。

- **macOS**: `~/Library/Application Support/beat-maker/settings.json`
- **Linux**: `$XDG_CONFIG_HOME/beat-maker/settings.json`（未設定時は `~/.config/beat-maker/settings.json`）
- **Windows**: `%APPDATA%\beat-maker\settings.json`

環境変数 `GEMINI_API_KEY` を設定して利用することもできます（既定モデル: `gemini-flash-latest`）。

### 2. 外部コーディング AI（`beat-maker-mcp` / Stdio・13 ツール）

リリースビルドを作成します:

```bash
cargo build --release -p beat-maker-mcp
```

`mcp_config.json` に以下を追加します。`--project` で GUI と同じ JSON ファイルを指定すると、AI からの編集が GUI にライブ同期されます（省略時はインメモリのデモプリセットで起動）。

```json
{
  "mcpServers": {
    "beat-maker": {
      "command": "/path/to/beat-maker/target/release/beat-maker-mcp",
      "args": ["--project", "/path/to/project.json"]
    }
  }
}
```

## ワークスペース構成 & 開発コマンド

- `crates/beat-maker-core` — パターンデータ、タイムライン状態、共通コマンド処理、音声エンジン、永続化・書き出し
- `crates/beat-maker-mcp` — `beat-maker-core` を操作する Stdio MCP サーバー（13 ツール）
- `crates/beat-maker-gui` — `beat-maker-core` を操作する `iced 0.14` デスクトップ GUI アプリケーション

開発時のチェックコマンド:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## ライセンス

`MIT OR Apache-2.0`
