# Phase 4.4 Command Palette - クイックスタート (5分)

**作成日**: 2026-06-12  
**対象**: 次の開発者向け  
**読了時間**: 5分

---

## ⚡ 30秒でStart

```bash
# Step 1: ビルド
cargo build --release

# Step 2: 実行
cargo run --release

# Step 3: Ctrl+P で Command Palette を開く
```

**完了！** これで Phase 4.4 が動作しています。

---

## 📁 重要ファイル 3つ

| ファイル | 内容 | 読了時間 |
|---------|------|--------|
| `PHASE_4.4_IMPLEMENTATION.md` | 詳細な実装ガイド | 30分 |
| `ARCHITECTURE.md` | アーキテクチャ詳細 | 20分 |
| `QUICKSTART.md` | このファイル | 5分 |

---

## ✅ 動作確認チェックリスト

```
実行: cargo run --release
  ↓
[ ] GUI が起動する
[ ] Ctrl+P を押す
[ ] パレットが表示される
[ ] テキストを入力 (例: "exp")
[ ] 検索結果が表示される
[ ] ↑↓ キーで選択
[ ] Enter で実行
[ ] Esc で閉じる
```

すべてチェックできれば成功！ 🎉

---

## 🔧 よくある作業

### Palette にアイテムを追加

```rust
// src/ui/command_palette/items.rs
pub fn initialize_palette(...) {
    let quick_actions = vec![
        PaletteItem::QuickAction {
            id: "my_action".to_string(),
            label: "My Action".to_string(),
            description: "Description".to_string(),
            icon: '✨',
        },
    ];
}
```

### アイテム実行後の処理

```rust
// src/ui/app.rs
fn handle_palette_selection(&mut self, item: PaletteItem) {
    match item {
        PaletteItem::QuickAction { id, .. } => {
            match id.as_str() {
                "my_action" => {
                    println!("My action executed!");
                }
                _ => {}
            }
        }
        _ => {}
    }
}
```

### 検索スコアを調整

```rust
// src/ui/command_palette/search.rs
pub fn fuzzy_match(pattern: &str, text: &str) -> f32 {
    // スコア計算
    // 現在:
    //   連続一致: +0.1
    //   早期一致: +0.2
    //   サブストリング: +0.3
    
    // 調整例:
    // score += 0.15;  // より強く重視
}
```

---

## 🚨 困った時

### Ctrl+P が反応しない

```bash
# チェック項目:
1. GUI が起動しているか: cargo run --release
2. コンソールにエラーがないか
3. batch_panel.rs の update() が呼ばれているか
```

### ビルドエラー: "cannot find module"

```bash
# 解決方法:
cargo clean
cargo build --release
```

### GUI がクラッシュする

```bash
# Backtrace を取得:
RUST_BACKTRACE=full cargo run --release 2>&1 | head -100
```

詳細は `PHASE_4.4_IMPLEMENTATION.md` を参照。

---

## 📚 詳しく知りたい時

| 知りたいこと | 参照先 |
|-----------|--------|
| 実装方法の詳細 | `PHASE_4.4_IMPLEMENTATION.md` §3 技術仕様 |
| アーキテクチャ | `ARCHITECTURE.md` |
| トラブルシューティング | `PHASE_4.4_IMPLEMENTATION.md` §4 |
| 全体設計 | `../CLAUDE.md` |
| 進捗状況 | `../PHASE_4_STATUS.md` |

---

## 🎯 次のステップ

### Phase 4.5 へ向けて

- [ ] Command Palette が完全に動作することを確認
- [ ] Pane Layout System の設計を開始
- [ ] SplitPane prototype を実装開始

### 今すぐ実施

1. `PHASE_4.4_IMPLEMENTATION.md` の詳細を読む (30分)
2. src/ui/command_palette/ のコードを読む (30分)
3.簡単な機能を追加してみる (1時間)

---

## 💡 開発のコツ

```bash
# インクリメンタルビルド（最速）
cargo build

# リリースビルド（最適化）
cargo build --release

# 特定ファイルのみビルド
cargo check --lib ui

# Watch モード（自動再ビルド）
cargo watch -x "build"
```

---

## 📊 プロジェクト状況

| 項目 | 状況 |
|-----|------|
| Phase 4.4 | ✅ 完了 |
| ビルド | ✅ 成功 (0 エラー) |
| GUI 実行 | ✅ 可能 |
| Command Palette | ✅ 動作中 |
| Phase 4.5 | ⏳ 次のステップ |

---

**Next**: `PHASE_4.4_IMPLEMENTATION.md` を読む (30分)  
**Reference**: `../CLAUDE.md` for 全体設計  
**Status**: Phase 4.4 ✅ Ready
