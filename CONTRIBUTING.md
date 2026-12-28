# 贡献指南

## 反馈问题

请[提交 issue](https://github.com/rivuletnet/rivulet/issues/new/choose)，写明系统、版本和重现步骤。日志和截图中可能包含节点名、访问过的网站和 Wi-Fi 名称，提交前请先检查。安全问题请[私下报告](SECURITY.md)。

较大的修改请先提交 issue 说明要解决的问题，确认方向后再编写代码。

## 构建和检查

Rust 工具链由 `rust-toolchain.toml` 固定，各客户端的构建方法见[从源码构建](docs/start/build.md)。

```sh
cargo build --locked
scripts/check.sh --dev                         # 检查整个工作区
scripts/check.sh --dev rivulet-transport pool  # 只运行一个包的一组测试
```

在仓库根目录预览文档：

```sh
npm ci
npm run docs:dev
```

代码约定见 [AGENTS.md](AGENTS.md)。用户可以感知的修改需要同时更新文档。

## 代码来源

不接受从其他 GPL 项目或没有许可证的项目中抄写、翻译的代码。没有公开规范的协议，由阅读过现有实现的人写成 [specs/](specs/) 中的规格，编写代码的人只阅读规格。提交时请说明参考过的资料。

## 授权

提交代码即表示：

- 代码由本人编写，或本人有权提交。
- 同意代码按 GPL-3.0-or-later 授权。
- 同意 Rivulet 的作者以后可以用其他许可再次授权这些代码。本人保留自己代码的版权。

---

By submitting code you confirm that you wrote it or may submit it, that it is licensed under GPL-3.0-or-later, and that the author of Rivulet may also license it under other terms. You keep the copyright of your code. Do not submit code copied or translated from other GPL projects or from projects without a license; for a protocol without a public specification, someone who has read an implementation writes a specification in [specs/](specs/), and whoever writes the code reads only that.
