# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.9.0](https://github.com/ThibaultJRD/lazyprune/compare/v0.8.1...v0.9.0) - 2026-12-07

### Features

- https://github.com/ThibaultJRD/lazyprune/pull/17
  - Warn before deleting the dependencies of a running dev server
- https://github.com/ThibaultJRD/lazyprune/pull/16
  - Collect each port process's directory, uptime and memory
  - Show each port's project, directory, uptime and memory
- https://github.com/ThibaultJRD/lazyprune/pull/15
  - Side column with status and an active types panel
  - Ports filters panel replaces the protocol popup
  - Aligned list columns and empty-list messages
  - Shared shortcuts in side panels, space selects a whole type
- https://github.com/ThibaultJRD/lazyprune/pull/10
  - Accept * wildcards in target indicators
  - Report skip-listed directories that are targets themselves
  - Delete read-only directory trees such as the Go module cache
  - Add default targets for Python, JVM, .NET, Go, Flutter and more
  - Hide items under 10 MB by default, a to show them
- https://github.com/ThibaultJRD/lazyprune/pull/8
  - Open items in the file manager and ports in the browser with o
  - Show freed space and free disk space on the tab bar
  - Hide directories smaller than --min-size
  - Rescan with r in prune mode

### Fixes

- https://github.com/ThibaultJRD/lazyprune/pull/13
  - Keep the deletion popup the same size during a deletion

### Maintenance

- https://github.com/ThibaultJRD/lazyprune/pull/19
  - Refresh the README and replace the screenshot with a demo GIF
- https://github.com/ThibaultJRD/lazyprune/pull/18
  - Ship static Linux binaries with each release

## [0.8.1](https://github.com/ThibaultJRD/lazyprune/compare/v0.8.0...v0.8.1) - 2026-12-03

### Maintenance

- Leave CI and repo-only files out of the published package ([#5](https://github.com/ThibaultJRD/lazyprune/pull/5))
- Automate releases with release-plz ([#5](https://github.com/ThibaultJRD/lazyprune/pull/5))
- Lint tests with clippy too ([#4](https://github.com/ThibaultJRD/lazyprune/pull/4))
