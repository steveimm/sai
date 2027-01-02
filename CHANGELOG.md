# Changelog

## [2.4.0](https://github.com/steveimm/sai/compare/v2.3.0...v2.4.0) (2027-01-02)


### Features

* download, upload and move files in the editor ([#202](https://github.com/steveimm/sai/issues/202)) ([f3f56e9](https://github.com/steveimm/sai/commit/f3f56e94380dfa158646f178817be52d4e7193c8))
* select several files in the tree with ctrl and shift ([f3f56e9](https://github.com/steveimm/sai/commit/f3f56e94380dfa158646f178817be52d4e7193c8)), refs [#198](https://github.com/steveimm/sai/issues/198)
* show PDF files in the editor ([#201](https://github.com/steveimm/sai/issues/201)) ([45735e4](https://github.com/steveimm/sai/commit/45735e4b6e6679439ea00bfe3e23042c980f6c52))


### Bug Fixes

* count every response of an answer in the status line and /usage ([a42b5e3](https://github.com/steveimm/sai/commit/a42b5e372cb6c54b27284f9d5c7adf427bdffd84))
* show the real number of reasoning tokens ([#199](https://github.com/steveimm/sai/issues/199)) ([a42b5e3](https://github.com/steveimm/sai/commit/a42b5e372cb6c54b27284f9d5c7adf427bdffd84))
* show the tokens of an answer that arrives at once ([#203](https://github.com/steveimm/sai/issues/203)) ([c4ad27f](https://github.com/steveimm/sai/commit/c4ad27f814e4f72c443b518f8afe2371b9a4d598))

## [2.3.0](https://github.com/steveimm/sai/compare/v2.2.2...v2.3.0) (2027-01-01)


### Features

* draw markdown in the colors and table style of Codex ([#192](https://github.com/steveimm/sai/issues/192)) ([1032b37](https://github.com/steveimm/sai/commit/1032b37e34b5012575d908aa3966de5d3fbe0e7c)), refs [#180](https://github.com/steveimm/sai/issues/180)
* edit and remove models in /provider ([#195](https://github.com/steveimm/sai/issues/195)) ([17cf654](https://github.com/steveimm/sai/commit/17cf6543a77306fc5d963eabbca4bdb5d5324e8b))
* open files side by side in up to four editor groups ([#196](https://github.com/steveimm/sai/issues/196)) ([2a7abe3](https://github.com/steveimm/sai/commit/2a7abe319ef61fd858ddcb8878c5085b514850d7)), refs [#176](https://github.com/steveimm/sai/issues/176)
* switch between Code, Chat and Terminal with alt+1, alt+2 and alt+3 ([#194](https://github.com/steveimm/sai/issues/194)) ([f094e9e](https://github.com/steveimm/sai/commit/f094e9ef1b55169754968548ef9164ab47cdee94))
* use the chat of sai serve on a phone ([#197](https://github.com/steveimm/sai/issues/197)) ([c6f98b0](https://github.com/steveimm/sai/commit/c6f98b05e55117e3156fde97ebe3779f4d4d396d)), refs [#138](https://github.com/steveimm/sai/issues/138)

## [2.2.2](https://github.com/steveimm/sai/compare/v2.2.1...v2.2.2) (2026-12-31)


### Bug Fixes

* ask for quick fixes with the errors at their current places ([d8b70e8](https://github.com/steveimm/sai/commit/d8b70e8b9ac95420d8307203cadb04a51a084e70))
* keep a long chain of links from leading out of a project ([9d631dc](https://github.com/steveimm/sai/commit/9d631dcc32cb082422c07830fc5f98b574155816))
* keep an older draft from replacing a newer unsaved text ([#184](https://github.com/steveimm/sai/issues/184)) ([d8b70e8](https://github.com/steveimm/sai/commit/d8b70e8b9ac95420d8307203cadb04a51a084e70))
* keep the output after a cut escape sequence ([#181](https://github.com/steveimm/sai/issues/181)) ([86a64fe](https://github.com/steveimm/sai/commit/86a64fed25f735db4e3c750b0bcc759c77d24344))
* leave the queue of the main agent alone in the side chat ([#190](https://github.com/steveimm/sai/issues/190)) ([f9463f2](https://github.com/steveimm/sai/commit/f9463f25718586adb51cf12fff0c8a97af2fb4a8))
* name no lines of a mention in the staged side of a diff ([d8b70e8](https://github.com/steveimm/sai/commit/d8b70e8b9ac95420d8307203cadb04a51a084e70))
* refuse a commit with staged files outside of the project folder ([9d631dc](https://github.com/steveimm/sai/commit/9d631dcc32cb082422c07830fc5f98b574155816))
* refuse a skill address with a query or a fragment ([86a64fe](https://github.com/steveimm/sai/commit/86a64fed25f735db4e3c750b0bcc759c77d24344))
* report when Claude Code falls back to another model after a safeguard flag ([#191](https://github.com/steveimm/sai/issues/191)) ([f4a6f93](https://github.com/steveimm/sai/commit/f4a6f93c8db68e10aa93fbdb0b99730a9ca6e0c8)), refs [#170](https://github.com/steveimm/sai/issues/170)
* send a pasted text that starts with / as a message ([77b7364](https://github.com/steveimm/sai/commit/77b7364d63c45551a6664fb3b9bf86a872b659e5))
* send the tools of the conversation to Codex for summaries too ([#189](https://github.com/steveimm/sai/issues/189)) ([2419990](https://github.com/steveimm/sai/commit/2419990873427eb034683f76e33f18d8c18e5ce5))
* show a changed picture whose name is not UTF-8 from its own file ([9d631dc](https://github.com/steveimm/sai/commit/9d631dcc32cb082422c07830fc5f98b574155816))
* show cache writes in /usage and leave out what the server did not report ([#185](https://github.com/steveimm/sai/issues/185)) ([77b7364](https://github.com/steveimm/sai/commit/77b7364d63c45551a6664fb3b9bf86a872b659e5))
* start Codex threads in the folder of the agent ([77b7364](https://github.com/steveimm/sai/commit/77b7364d63c45551a6664fb3b9bf86a872b659e5))
* stop the part of a language server that the button was pressed for ([d8b70e8](https://github.com/steveimm/sai/commit/d8b70e8b9ac95420d8307203cadb04a51a084e70))


### Performance Improvements

* check the size of a clipboard text or image before encoding it ([b23e815](https://github.com/steveimm/sai/commit/b23e815a068367eff2e6ea1d1d931bdc8fb1a650))
* clean and wrap a streaming thought one line at a time ([77b7364](https://github.com/steveimm/sai/commit/77b7364d63c45551a6664fb3b9bf86a872b659e5))
* collect the places of a symbol without copying them for each one ([d8b70e8](https://github.com/steveimm/sai/commit/d8b70e8b9ac95420d8307203cadb04a51a084e70))
* keep one copy of the output of a watcher ([86a64fe](https://github.com/steveimm/sai/commit/86a64fed25f735db4e3c750b0bcc759c77d24344))
* leave the views alone when the errors have not changed ([d8b70e8](https://github.com/steveimm/sai/commit/d8b70e8b9ac95420d8307203cadb04a51a084e70))
* match the filter of a dialog once per change ([77b7364](https://github.com/steveimm/sai/commit/77b7364d63c45551a6664fb3b9bf86a872b659e5))
* skip repeated work in the git summary, terminal links and pane sizes ([#186](https://github.com/steveimm/sai/issues/186)) ([ebfba7d](https://github.com/steveimm/sai/commit/ebfba7d85aa3587167bf1ff9f6844210eac6b6fd))
* skip repeated work when tool calls run and requests are built ([#187](https://github.com/steveimm/sai/issues/187)) ([567c47e](https://github.com/steveimm/sai/commit/567c47ef8d7776cf4202c904c5912466b27e56ee))
* take the label of a stopped task from the task itself ([b23e815](https://github.com/steveimm/sai/commit/b23e815a068367eff2e6ea1d1d931bdc8fb1a650))

## [2.2.1](https://github.com/steveimm/sai/compare/v2.2.0...v2.2.1) (2026-12-31)


### Features

* click action hints and approval choices in the terminal ([#177](https://github.com/steveimm/sai/issues/177)) ([545da1b](https://github.com/steveimm/sai/commit/545da1b6b3d65d8d82b157a925dd1ecf9f88af5e))
* shorten the prompts that sai sends to the model ([#179](https://github.com/steveimm/sai/issues/179)) ([e6ec363](https://github.com/steveimm/sai/commit/e6ec3637d819636ccbdbbe5c79221f3a55b946f4))

## [2.2.0](https://github.com/steveimm/sai/compare/v2.1.1...v2.2.0) (2026-12-30)


### Features

* add files to sai from editor tabs ([5665894](https://github.com/steveimm/sai/commit/5665894a0f5f02d79876c3d634388eb19a209578))
* group running and finished background tasks ([5665894](https://github.com/steveimm/sai/commit/5665894a0f5f02d79876c3d634388eb19a209578))
* show memory activity and improve editor search ([#173](https://github.com/steveimm/sai/issues/173)) ([5665894](https://github.com/steveimm/sai/commit/5665894a0f5f02d79876c3d634388eb19a209578))
* switch agents independently of folders in the browser ([#174](https://github.com/steveimm/sai/issues/174)) ([c3d4341](https://github.com/steveimm/sai/commit/c3d43410a7b6a3ed94a549cbf4e18597c9030041))
* use Codex as a model provider ([#171](https://github.com/steveimm/sai/issues/171)) ([d99c081](https://github.com/steveimm/sai/commit/d99c08134851d7fc8daa17aaae032e9382957501))
* use shell terminals in a dedicated browser view ([#175](https://github.com/steveimm/sai/issues/175)) ([3baab20](https://github.com/steveimm/sai/commit/3baab20de56a4ea8e4059d6e64c6e84f3a77a2bd))


### Bug Fixes

* center the version in the browser ([5665894](https://github.com/steveimm/sai/commit/5665894a0f5f02d79876c3d634388eb19a209578))
* restore the selected shell when returning to a folder ([3baab20](https://github.com/steveimm/sai/commit/3baab20de56a4ea8e4059d6e64c6e84f3a77a2bd))
* show errors and warnings on the diff scroll bar ([5665894](https://github.com/steveimm/sai/commit/5665894a0f5f02d79876c3d634388eb19a209578))

## [2.1.1](https://github.com/steveimm/sai/compare/v2.1.0...v2.1.1) (2026-12-29)


### Features

* mark changes and errors on the scroll bar of the editor ([#168](https://github.com/steveimm/sai/issues/168)) ([b43ba70](https://github.com/steveimm/sai/commit/b43ba701f04a455b450050612856c8b2be5062dd))
* show the version of sai in the top bar of the browser ([#167](https://github.com/steveimm/sai/issues/167)) ([4f8d8ae](https://github.com/steveimm/sai/commit/4f8d8aedd1575cbcc614607a792692789a02b9c6))


### Bug Fixes

* update the marks of changed lines after a commit or branch switch ([b43ba70](https://github.com/steveimm/sai/commit/b43ba701f04a455b450050612856c8b2be5062dd))

## [2.1.0](https://github.com/steveimm/sai/compare/v2.0.2...v2.1.0) (2026-12-28)


### Features

* a list of files behind each part of the path above the text ([ef114b8](https://github.com/steveimm/sai/commit/ef114b852d2ac21d90bc50d46ee626def0c8ed11))
* add files and folders to sai and copy paths with a right click ([d9e9260](https://github.com/steveimm/sai/commit/d9e92606d08904cb9e7e8e8c034bab30bbe63714))
* complete a folder with tab in the list of folders in the browser ([9aee99c](https://github.com/steveimm/sai/commit/9aee99cf01d804353d2b2ed3f93072636ad39790))
* keep open folders at the top of the file tree in the browser ([d9e9260](https://github.com/steveimm/sai/commit/d9e92606d08904cb9e7e8e8c034bab30bbe63714))
* keep sai when you open another folder in the browser ([#163](https://github.com/steveimm/sai/issues/163)) ([2833dab](https://github.com/steveimm/sai/commit/2833dab89cc50226261a1b89f2e97613813e1ab6))
* mark changes in the file tree in the browser ([#162](https://github.com/steveimm/sai/issues/162)) ([d9e9260](https://github.com/steveimm/sai/commit/d9e92606d08904cb9e7e8e8c034bab30bbe63714))
* marks for changes and matches on a wider scroll bar in the browser ([f935468](https://github.com/steveimm/sai/commit/f9354682f7686de3302e58d8be22beccd55e0175))
* open and edit files outside of the folder in the browser ([#165](https://github.com/steveimm/sai/issues/165)) ([ef114b8](https://github.com/steveimm/sai/commit/ef114b852d2ac21d90bc50d46ee626def0c8ed11))
* resize both columns of a diff in the browser ([f935468](https://github.com/steveimm/sai/commit/f9354682f7686de3302e58d8be22beccd55e0175))
* select and copy the text in the input box with the mouse ([b27548a](https://github.com/steveimm/sai/commit/b27548a5c12e9017a0826031ab4b0830977e5554))
* show all lines in a diff in the browser ([#166](https://github.com/steveimm/sai/issues/166)) ([f935468](https://github.com/steveimm/sai/commit/f9354682f7686de3302e58d8be22beccd55e0175))
* show who has changed a line, and mark changed lines in the editor ([f935468](https://github.com/steveimm/sai/commit/f9354682f7686de3302e58d8be22beccd55e0175))


### Bug Fixes

* a pinned message stays in place while the conversation scrolls ([b27548a](https://github.com/steveimm/sai/commit/b27548a5c12e9017a0826031ab4b0830977e5554))
* clear highlights on changed lines in a diff ([f935468](https://github.com/steveimm/sai/commit/f9354682f7686de3302e58d8be22beccd55e0175))
* go to the right line after a file is opened with ctrl+p ([ef114b8](https://github.com/steveimm/sai/commit/ef114b852d2ac21d90bc50d46ee626def0c8ed11))
* no stray letters next to emoji in the browser ([#161](https://github.com/steveimm/sai/issues/161)) ([b27548a](https://github.com/steveimm/sai/commit/b27548a5c12e9017a0826031ab4b0830977e5554))
* publish a branch in the browser without pushing its new commits ([#159](https://github.com/steveimm/sai/issues/159)) ([9aee99c](https://github.com/steveimm/sai/commit/9aee99cf01d804353d2b2ed3f93072636ad39790))
* use cmd in place of ctrl on macOS for all shortcuts in the browser ([#164](https://github.com/steveimm/sai/issues/164)) ([4d0d8df](https://github.com/steveimm/sai/commit/4d0d8dfa9d5231fbf78af8a6ef531c6cb41c9373))


### Performance Improvements

* compare large files with many changes much faster in the browser ([f935468](https://github.com/steveimm/sai/commit/f9354682f7686de3302e58d8be22beccd55e0175))

## [2.0.2](https://github.com/steveimm/sai/compare/v2.0.1...v2.0.2) (2026-12-27)


### Features

* search the list of shortcuts in the browser ([aaa44f7](https://github.com/steveimm/sai/commit/aaa44f7e4fd4df30697b28c2537cb3a2b0d73383))
* word wrap in the editor in the browser with alt+z ([#157](https://github.com/steveimm/sai/issues/157)) ([aaa44f7](https://github.com/steveimm/sai/commit/aaa44f7e4fd4df30697b28c2537cb3a2b0d73383))

## [2.0.1](https://github.com/steveimm/sai/compare/v2.0.0...v2.0.1) (2026-12-27)


### Features

* paste images into sai in the browser ([#156](https://github.com/steveimm/sai/issues/156)) ([2bf9ef0](https://github.com/steveimm/sai/commit/2bf9ef034e0baf4002d94b4797713baebbe50c80))
* paste images over SSH with ssh -X ([2bf9ef0](https://github.com/steveimm/sai/commit/2bf9ef034e0baf4002d94b4797713baebbe50c80))


### Bug Fixes

* give sai in the browser the colors of the page ([#152](https://github.com/steveimm/sai/issues/152)) ([5fe2d12](https://github.com/steveimm/sai/commit/5fe2d1262b23eb060f49c905191ec6c25813cc0a))
* no answer of the terminal in the input box in GNU Screen ([#155](https://github.com/steveimm/sai/issues/155)) ([87f3bdc](https://github.com/steveimm/sai/commit/87f3bdc8dad08172269bdb7adddafd19ca63ba16))
* put the cross of the lower pane at its edge ([#153](https://github.com/steveimm/sai/issues/153)) ([42ff61a](https://github.com/steveimm/sai/commit/42ff61a974245bfbf83b336f4f2ea86ccfe831c9))
* say that the latest version is already installed ([42ff61a](https://github.com/steveimm/sai/commit/42ff61a974245bfbf83b336f4f2ea86ccfe831c9))
* show all colors over SSH when the terminal has them ([5fe2d12](https://github.com/steveimm/sai/commit/5fe2d1262b23eb060f49c905191ec6c25813cc0a))
* switch between light and dark in Chat too, from the bar at the top ([42ff61a](https://github.com/steveimm/sai/commit/42ff61a974245bfbf83b336f4f2ea86ccfe831c9))

## [2.0.0](https://github.com/steveimm/sai/compare/v1.5.1...v2.0.0) (2026-12-27)


### Features

* browse, create, rename and delete files in the browser ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* code with sai in the browser with sai serve ([#150](https://github.com/steveimm/sai/issues/150)) ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* edit a file in its diff, and take back single changes ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* edit files in the browser, and keep unsaved text over a reload ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* errors, completions, definitions, rename and fixes in the browser ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* images, videos and sounds in the browser, also in the changes ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* install language servers for Python, TypeScript, Rust and C++ ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* open files from the output of sai, and add lines to its input ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* open several folders in one sai serve, each with its own sai ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* run terminals in the browser, which go on without the page ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* search, replace and open files by name in the browser ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* see and accept changes in the browser in a folder without git ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* see in the terminal what happens in sai serve ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* see the commits of a branch and what each one has changed ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* stage, discard, commit, push and pull in the browser ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* switch and create branches in the browser ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* use the right Python environment for each part of a project ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))


### Bug Fixes

* a .gitignore of any size cannot use up the memory ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))
* find and grep name each folder that they leave out ([6c13f48](https://github.com/steveimm/sai/commit/6c13f4846c7c8aa87d99022c3c89dbd6cd0f4ced))

## [1.5.1](https://github.com/steveimm/sai/compare/v1.5.0...v1.5.1) (2026-12-25)


### Bug Fixes

* correct outdated texts in the interface and the guides ([#135](https://github.com/steveimm/sai/issues/135)) ([fa99fbb](https://github.com/steveimm/sai/commit/fa99fbbedb76139d43a27a64e445f791a538294a))
* do not repeat the path of the conversation in each summary ([#136](https://github.com/steveimm/sai/issues/136)) ([9346d22](https://github.com/steveimm/sai/commit/9346d229952822c77c4164a5b24f43799c179e62)), refs [#106](https://github.com/steveimm/sai/issues/106)
* show errors in red and warnings in yellow ([#134](https://github.com/steveimm/sai/issues/134)) ([b382681](https://github.com/steveimm/sai/commit/b38268180d613ba35fd2d8d63779b899058b9e64))
* show how many tokens a compaction has freed ([#132](https://github.com/steveimm/sai/issues/132)) ([7aabe06](https://github.com/steveimm/sai/commit/7aabe0616069ed062502e94155c8bc17727f8682))

## [1.5.0](https://github.com/steveimm/sai/compare/v1.4.0...v1.5.0) (2026-12-25)


### Features

* keep notes across sessions, with /memory to see and delete them ([#124](https://github.com/steveimm/sai/issues/124)) ([b1f8dc3](https://github.com/steveimm/sai/commit/b1f8dc3b257811632dc9f0e9539cc02b96399b51)), refs [#90](https://github.com/steveimm/sai/issues/90)
* let /btw read files and the web, and clear it with ctrl+x ([#129](https://github.com/steveimm/sai/issues/129)) ([3424476](https://github.com/steveimm/sai/commit/342447682d392f1be2bfaf707a980c3e2540c4dd))
* pin the previous or next message with shift+↑ and shift+↓ ([#126](https://github.com/steveimm/sai/issues/126)) ([049b067](https://github.com/steveimm/sai/commit/049b067625b173fab0f6526c8fc8db93a473b48e))
* reject a flagged call after 30 seconds without input ([#131](https://github.com/steveimm/sai/issues/131)) ([d22d8cb](https://github.com/steveimm/sai/commit/d22d8cb0d52933fc67f56d16db937e8b4d88838f))
* see, add, change and delete environment variables with /env ([#128](https://github.com/steveimm/sai/issues/128)) ([9d3302f](https://github.com/steveimm/sai/commit/9d3302f742ca20d0bbb3048b461c93ce3bc92784))
* set environment variables in config.toml ([#122](https://github.com/steveimm/sai/issues/122)) ([8960e17](https://github.com/steveimm/sai/commit/8960e1745a331a5cf2f1e63e83656fe59a90f61c))
* set up MCP servers and skills with sai mcp and sai skill ([#119](https://github.com/steveimm/sai/issues/119)) ([de02ec3](https://github.com/steveimm/sai/commit/de02ec309ed9ddeca6b91ff6d74ed766c3c1a9c0))
* show the task of a new subagent when its call is opened ([422ccc3](https://github.com/steveimm/sai/commit/422ccc3fbdfc259a0097d734df09749763338cc0))


### Bug Fixes

* do not show a line of config.toml in an error, as it can have a key ([9d3302f](https://github.com/steveimm/sai/commit/9d3302f742ca20d0bbb3048b461c93ce3bc92784))
* send a web search again that was refused because of a limit ([#121](https://github.com/steveimm/sai/issues/121)) ([9a67ec2](https://github.com/steveimm/sai/commit/9a67ec2177d65721becdf92ffdd73ced9a7eda3c))

## [1.4.0](https://github.com/steveimm/sai/compare/v1.3.0...v1.4.0) (2026-12-25)


### Features

* edit waiting messages only with alt+↑, no longer with shift+← ([#109](https://github.com/steveimm/sai/issues/109)) ([a380979](https://github.com/steveimm/sai/commit/a380979d3c76a64ad474e737b21a196a4be6b7f7))
* let a subagent work in a folder of its own ([#117](https://github.com/steveimm/sai/issues/117)) ([05cacff](https://github.com/steveimm/sai/commit/05cacfff3f88f4d8586f84a92b1b08d5127dd91f))
* let the agent read files with line numbers ([#110](https://github.com/steveimm/sai/issues/110)) ([d5aea16](https://github.com/steveimm/sai/commit/d5aea1694a542fd0ffbcfc12bd3c478b82c958cd))
* make a recap at once, also while the agent works ([#114](https://github.com/steveimm/sai/issues/114)) ([97a686c](https://github.com/steveimm/sai/commit/97a686c8948483359a8d5020f735719759e14d4b))
* resume subagents after sai was restarted ([#111](https://github.com/steveimm/sai/issues/111)) ([aa3be4a](https://github.com/steveimm/sai/commit/aa3be4a98e76d8549b928ee2231337b92bf2988e))
* say "Queuing" while a subagent waits for its turn ([#108](https://github.com/steveimm/sai/issues/108)) ([0627171](https://github.com/steveimm/sai/commit/0627171bb99f20197cd20c38e296a28f811c48e8))
* say "Steer or follow up" in the input box while the agent works ([#103](https://github.com/steveimm/sai/issues/103)) ([4be18f1](https://github.com/steveimm/sai/commit/4be18f1307d575517fc3fd6efae9fafd0856afce))
* show only the tokens in use in the list of subagents ([#101](https://github.com/steveimm/sai/issues/101)) ([e90c68e](https://github.com/steveimm/sai/commit/e90c68eb6d6866b2e816aa8734df622db78d6b53))
* show the title and the message when the agent writes to a subagent ([#112](https://github.com/steveimm/sai/issues/112)) ([80834fb](https://github.com/steveimm/sai/commit/80834fbf0acdca19d4353c1a3b5055ff6057df4e))
* tell the model which messages come from sai ([#113](https://github.com/steveimm/sai/issues/113)) ([956eb93](https://github.com/steveimm/sai/commit/956eb932f18554e06ad8af190d1326435004cf60))
* turn skills and MCP servers on or off in /skills and /mcp ([#118](https://github.com/steveimm/sai/issues/118)) ([4440767](https://github.com/steveimm/sai/commit/44407679dd113a495fa85a644b2037390b2866d3))


### Bug Fixes

* do not send all instructions again only because sai was updated ([#107](https://github.com/steveimm/sai/issues/107)) ([edb8346](https://github.com/steveimm/sai/commit/edb834642f13cc42a614cf5157c8300d90f397dc))
* end the download and install messages without a period ([#104](https://github.com/steveimm/sai/issues/104)) ([e78fce9](https://github.com/steveimm/sai/commit/e78fce901163181254d1cc11889014d7ba7728c6))
* keep the usage of the Claude plan from falling back to 0% ([#116](https://github.com/steveimm/sai/issues/116)) ([1ac3abc](https://github.com/steveimm/sai/commit/1ac3abcf29f8d6ecf44343a0fb081f57d20ed8ac))
* keep the working indicator steady while you type ([#115](https://github.com/steveimm/sai/issues/115)) ([de8496c](https://github.com/steveimm/sai/commit/de8496c9ce1c010d4f32148c523bac29225125dc))

## [1.3.0](https://github.com/steveimm/sai/compare/v1.2.2...v1.3.0) (2026-12-24)


### Features

* add the skill subagent-orchestrate for work with several subagents ([#93](https://github.com/steveimm/sai/issues/93)) ([e5d425a](https://github.com/steveimm/sai/commit/e5d425a2761d9b0d0fa4bdeeb18e8ce6d82a71a4))
* choose how many subagents run at once ([#96](https://github.com/steveimm/sai/issues/96)) ([5f1c81c](https://github.com/steveimm/sai/commit/5f1c81c88fec51b231cdc0740d7b2829b70c8cbf))
* choose the model and effort of the subagent on screen ([d485327](https://github.com/steveimm/sai/commit/d485327845707fde2d0272577f5854e83f0535a4))
* choose the model and the effort of a subagent ([05f39c0](https://github.com/steveimm/sai/commit/05f39c0fd4c258e5a5936626b94c902bc833087e))
* let the main agent look at what a subagent is doing ([#94](https://github.com/steveimm/sai/issues/94)) ([eef6cd6](https://github.com/steveimm/sai/commit/eef6cd6c9b9c625cbd455b4d0f8726625206c8c6))
* let the main agent steer a subagent that runs ([#99](https://github.com/steveimm/sai/issues/99)) ([e1a19ab](https://github.com/steveimm/sai/commit/e1a19abd7c0c260d7dc4a03a6e768de797295f41))
* open subagents, background tasks and list items with a click ([#91](https://github.com/steveimm/sai/issues/91)) ([09344ea](https://github.com/steveimm/sai/commit/09344eaeb72a3f1975ea56b2d78a70880ea4a51b))
* pause and resume subagents ([#92](https://github.com/steveimm/sai/issues/92)) ([05f39c0](https://github.com/steveimm/sai/commit/05f39c0fd4c258e5a5936626b94c902bc833087e))
* send a follow-up with tab ([#100](https://github.com/steveimm/sai/issues/100)) ([e967139](https://github.com/steveimm/sai/commit/e967139c2202e62d6e0b841d9266f05a713f91c5))
* show each skill that you or the agent uses ([#98](https://github.com/steveimm/sai/issues/98)) ([b2c9dd0](https://github.com/steveimm/sai/commit/b2c9dd0ba1cffc51bb6b9d6635faed2e83746964))
* show the context of each subagent in the list ([5f1c81c](https://github.com/steveimm/sai/commit/5f1c81c88fec51b231cdc0740d7b2829b70c8cbf))
* show the name of the session in the status line ([#95](https://github.com/steveimm/sai/issues/95)) ([d388431](https://github.com/steveimm/sai/commit/d3884310bfdff7dff6066deda9c3e2059d7f6d73))
* show the parts of the status line in different colors ([#89](https://github.com/steveimm/sai/issues/89)) ([6323092](https://github.com/steveimm/sai/commit/6323092683909fc42cb6f24708ac04e79826d710))
* show which messages to a subagent come from the main agent ([e1a19ab](https://github.com/steveimm/sai/commit/e1a19abd7c0c260d7dc4a03a6e768de797295f41))
* use several skills with one message ([b2c9dd0](https://github.com/steveimm/sai/commit/b2c9dd0ba1cffc51bb6b9d6635faed2e83746964))
* work with the subagent on screen ([#97](https://github.com/steveimm/sai/issues/97)) ([d485327](https://github.com/steveimm/sai/commit/d485327845707fde2d0272577f5854e83f0535a4))


### Bug Fixes

* keep the focus on the list of agents after choosing one ([09344ea](https://github.com/steveimm/sai/commit/09344eaeb72a3f1975ea56b2d78a70880ea4a51b))
* keep the kind of each waiting message when another one is sent ([e967139](https://github.com/steveimm/sai/commit/e967139c2202e62d6e0b841d9266f05a713f91c5))
* show the header in the view of a subagent ([d485327](https://github.com/steveimm/sai/commit/d485327845707fde2d0272577f5854e83f0535a4))


### Performance Improvements

* write a cheaper prompt cache for subagents of Claude Code ([#87](https://github.com/steveimm/sai/issues/87)) ([ab56437](https://github.com/steveimm/sai/commit/ab564373d5c8312db748d26e2e8f0be38d02c50f))

## [1.2.2](https://github.com/steveimm/sai/compare/v1.2.1...v1.2.2) (2026-12-24)


### Bug Fixes

* answer an MCP call with half of an emoji at once ([#79](https://github.com/steveimm/sai/issues/79)) ([239b553](https://github.com/steveimm/sai/commit/239b553306a62d646c151a54f8d1aac5a5b5574f))
* answer side questions when only max_tokens is too large ([6a3033b](https://github.com/steveimm/sai/commit/6a3033bd17ab25a8fa3b75bbf3679d496951dffc))
* count the cost of a call when the request after it is stopped ([2dc50eb](https://github.com/steveimm/sai/commit/2dc50ebff582a14dc26ff0385006371f11460f0c))
* do not take an answer that the server broke off as complete ([#82](https://github.com/steveimm/sai/issues/82)) ([cde78b0](https://github.com/steveimm/sai/commit/cde78b076614e62a39d5fd20f520eb6a7fdbefbb))
* find a skill whose folder has a Korean or accented name ([#80](https://github.com/steveimm/sai/issues/80)) ([8d4948b](https://github.com/steveimm/sai/commit/8d4948bd609ab603139ad95dcfd8e2a160d41a4e))
* go on after a step with an image that is too long for the window ([6a3033b](https://github.com/steveimm/sai/commit/6a3033bd17ab25a8fa3b75bbf3679d496951dffc))
* go on when a server refuses an image inside the stream ([cde78b0](https://github.com/steveimm/sai/commit/cde78b076614e62a39d5fd20f520eb6a7fdbefbb))
* keep a long first prompt that fits with a shorter answer ([cde78b0](https://github.com/steveimm/sai/commit/cde78b076614e62a39d5fd20f520eb6a7fdbefbb))
* keep all entries of a session when the disk was full ([#81](https://github.com/steveimm/sai/issues/81)) ([5542c61](https://github.com/steveimm/sai/commit/5542c6118f928d285157bf24da5c5ff533051a57))
* keep code free of markup in web_fetch ([#83](https://github.com/steveimm/sai/issues/83)) ([541a155](https://github.com/steveimm/sai/commit/541a1554184a33184374783b1c6ce13f5ada3404))
* keep the next line when a color code in the output was cut ([f8bc4e6](https://github.com/steveimm/sai/commit/f8bc4e64f32188d614b4911442a1238453fc5b1a))
* list the background processes that have finished last ([f8bc4e6](https://github.com/steveimm/sai/commit/f8bc4e64f32188d614b4911442a1238453fc5b1a))
* never make a call that Claude Code has refused ([#85](https://github.com/steveimm/sai/issues/85)) ([2dc50eb](https://github.com/steveimm/sai/commit/2dc50ebff582a14dc26ff0385006371f11460f0c))
* open a session with half an entry while the disk is full ([5542c61](https://github.com/steveimm/sai/commit/5542c6118f928d285157bf24da5c5ff533051a57))
* run commands also after hundreds of background tasks ([#78](https://github.com/steveimm/sai/issues/78)) ([f8bc4e6](https://github.com/steveimm/sai/commit/f8bc4e64f32188d614b4911442a1238453fc5b1a))
* say only how many subagents follow in the list ([#77](https://github.com/steveimm/sai/issues/77)) ([af0dc03](https://github.com/steveimm/sai/commit/af0dc0336e07ea082709033220af826ec41d9ce8))
* say when grep stops at binary data in a text file ([#84](https://github.com/steveimm/sai/issues/84)) ([5a7216f](https://github.com/steveimm/sai/commit/5a7216fc696a22d431925abd733035f53c4c6784))
* say when the tasks of a session that was left are still ending ([5542c61](https://github.com/steveimm/sai/commit/5542c6118f928d285157bf24da5c5ff533051a57))
* select whole words with accents, in Thai and in Hindi ([d971141](https://github.com/steveimm/sai/commit/d971141f570fda43208376b49f39a662ffa4e511))
* show all of a command in the question about it ([#86](https://github.com/steveimm/sai/issues/86)) ([d971141](https://github.com/steveimm/sai/commit/d971141f570fda43208376b49f39a662ffa4e511))
* show text with half-width Japanese letters in full ([d971141](https://github.com/steveimm/sai/commit/d971141f570fda43208376b49f39a662ffa4e511))
* tell the model the right path of AGENTS.md in any script ([8d4948b](https://github.com/steveimm/sai/commit/8d4948bd609ab603139ad95dcfd8e2a160d41a4e))
* use the window that a server names for every kind of request ([#75](https://github.com/steveimm/sai/issues/75)) ([6a3033b](https://github.com/steveimm/sai/commit/6a3033bd17ab25a8fa3b75bbf3679d496951dffc))

## [1.2.1](https://github.com/steveimm/sai/compare/v1.2.0...v1.2.1) (2026-12-24)


### Bug Fixes

* answer a call with half of an emoji at once ([#66](https://github.com/steveimm/sai/issues/66)) ([8607c95](https://github.com/steveimm/sai/commit/8607c950341a2793937d0581360119db615be09f))
* ask before ctrl+c ends background tasks ([#58](https://github.com/steveimm/sai/issues/58)) ([a4eaabf](https://github.com/steveimm/sai/commit/a4eaabfe2f96e8602650af9b5c8793553c1105e1))
* ask before quitting while the agent works ([#71](https://github.com/steveimm/sai/issues/71)) ([d7dee87](https://github.com/steveimm/sai/commit/d7dee8752d5126be6632cfdee357a9e8ac0892b8))
* ask servers on the same computer without the proxy ([a49d7f6](https://github.com/steveimm/sai/commit/a49d7f67f8ed8d228470be987cdf1b752ce579ac))
* compact a conversation with images when it is too long ([daf968c](https://github.com/steveimm/sai/commit/daf968c8c0e860f2badf609d946680a816534cba))
* compact when a server does not say how small its window is ([#56](https://github.com/steveimm/sai/issues/56)) ([437212e](https://github.com/steveimm/sai/commit/437212e391286d7b4968f3155df6ca94a97f8268))
* compact when LM Studio reports a full window ([0736901](https://github.com/steveimm/sai/commit/07369013c5a68e26626d7294ecf00af5a1fbd453))
* continue sessions on file systems without locks ([2b2a79e](https://github.com/steveimm/sai/commit/2b2a79e727fa0135e461026a931e36e0f468f8df))
* copy and paste all letters on macOS without a UTF-8 locale ([81c48c0](https://github.com/steveimm/sai/commit/81c48c0c5a532138d9608c619df0e3429d02b0a8))
* count the cost of every answer of Claude Code ([16438b3](https://github.com/steveimm/sai/commit/16438b3470d5db5e649a4a69a65c809fff37b6b6))
* count the output of a ! command in the context at once ([2045031](https://github.com/steveimm/sai/commit/2045031b1179b8d63d349ae3c5602b55e4ced6b7))
* declare MCP tools with alternatives in their schema ([d7a54f5](https://github.com/steveimm/sai/commit/d7a54f5910046e4d70fd22303e9aff3d819e82f4))
* do not add a model once another field of /provider is edited ([#48](https://github.com/steveimm/sai/issues/48)) ([6536c3d](https://github.com/steveimm/sai/commit/6536c3db90c7b8eb4ea8ec86d89cca02a228dace))
* do not add a server to config.toml a second time ([11333f0](https://github.com/steveimm/sai/commit/11333f018d6c15870601557c2c54a4b9dcea3afe))
* do not edit the wrong place when old_text ends in a space ([056b713](https://github.com/steveimm/sai/commit/056b713ea8c6fd80a777b9df870031df4546c22b))
* do not repeat a request that a safety check has stopped ([16438b3](https://github.com/steveimm/sai/commit/16438b3470d5db5e649a4a69a65c809fff37b6b6))
* do not send the old address, which can have a key, to a redirect ([83298b2](https://github.com/steveimm/sai/commit/83298b20c78b0a8936cdd4dc6dd00606390450bb))
* do not use agent files that others can put into /tmp ([11333f0](https://github.com/steveimm/sai/commit/11333f018d6c15870601557c2c54a4b9dcea3afe))
* draw tables with emoji in centered columns ([#52](https://github.com/steveimm/sai/issues/52)) ([51065d5](https://github.com/steveimm/sai/commit/51065d55f3cf2ab9535127494b788855d6ec9995))
* edit queued messages with shift+← too, such as in VS Code ([a4eaabf](https://github.com/steveimm/sai/commit/a4eaabfe2f96e8602650af9b5c8793553c1105e1))
* end a drag when the mouse button is released outside of sai ([#46](https://github.com/steveimm/sai/issues/46)) ([7e45c3f](https://github.com/steveimm/sai/commit/7e45c3f10d8358c8df7f025d05a13c3d667398f9))
* end with an error when a part of sai crashes ([8cce360](https://github.com/steveimm/sai/commit/8cce360a6a82f8981fb6ca6eda7fb51cdccbdea7))
* find files with accents or Korean letters in their names on macOS ([bec94c4](https://github.com/steveimm/sai/commit/bec94c4686c707533d1a389b3703c4a5ba2f1298))
* give a slow server 30 minutes for the first word of an answer ([83298b2](https://github.com/steveimm/sai/commit/83298b20c78b0a8936cdd4dc6dd00606390450bb))
* give the model every report of a background task with Claude Code ([#51](https://github.com/steveimm/sai/issues/51)) ([16438b3](https://github.com/steveimm/sai/commit/16438b3470d5db5e649a4a69a65c809fff37b6b6))
* give the model results of background tasks only once ([#62](https://github.com/steveimm/sai/issues/62)) ([2045031](https://github.com/steveimm/sai/commit/2045031b1179b8d63d349ae3c5602b55e4ced6b7))
* go back a word with option+← on macOS while a command runs ([a4eaabf](https://github.com/steveimm/sai/commit/a4eaabfe2f96e8602650af9b5c8793553c1105e1))
* go on after a tool call with Gemini 3 ([0736901](https://github.com/steveimm/sai/commit/07369013c5a68e26626d7294ecf00af5a1fbd453))
* go on when a model server refuses an image ([#68](https://github.com/steveimm/sai/issues/68)) ([a49d7f6](https://github.com/steveimm/sai/commit/a49d7f67f8ed8d228470be987cdf1b752ce579ac))
* insert an image from ctrl+v where the cursor was ([ce87f6c](https://github.com/steveimm/sai/commit/ce87f6c9c37a34224f48b9a43093cec0cd97626e))
* keep a side question that waits when the session ends ([7e45c3f](https://github.com/steveimm/sai/commit/7e45c3f10d8358c8df7f025d05a13c3d667398f9))
* keep diffs readable on light terminals with unknown colors ([8cce360](https://github.com/steveimm/sai/commit/8cce360a6a82f8981fb6ca6eda7fb51cdccbdea7))
* keep each image with its label after editing with ctrl+g ([#63](https://github.com/steveimm/sai/issues/63)) ([ce87f6c](https://github.com/steveimm/sai/commit/ce87f6c9c37a34224f48b9a43093cec0cd97626e))
* keep every queued message with a skill when it returns ([3d93a06](https://github.com/steveimm/sai/commit/3d93a06f067a90de9d53f1d1cf133faf64d12aeb))
* keep in view what is read while an answer arrives ([#53](https://github.com/steveimm/sai/issues/53)) ([14ad352](https://github.com/steveimm/sai/commit/14ad3524eefd34e6fb5105c15a3b7f371aa0e850))
* keep MCP servers with similar names apart ([6b3693c](https://github.com/steveimm/sai/commit/6b3693c39c3a5b67a735edc9eadc1ca64c7632fc))
* keep passwords of git remotes out of the requests of auto mode ([7551db7](https://github.com/steveimm/sai/commit/7551db7d515d653833d93c7cba94eb7839142bce))
* keep running when an answer has thousands of nested quotes ([51065d5](https://github.com/steveimm/sai/commit/51065d55f3cf2ab9535127494b788855d6ec9995))
* keep sai -p running when it was started with nohup ([#41](https://github.com/steveimm/sai/issues/41)) ([f6abc8c](https://github.com/steveimm/sai/commit/f6abc8c24d371d37c6bfa53b439bd0e968347651))
* keep the code of a web page unchanged in web_fetch ([bfcfbb7](https://github.com/steveimm/sai/commit/bfcfbb74b5d099c8e20b022706c46985f0fc72e5))
* keep the cursor on the current model when the models arrive late ([#44](https://github.com/steveimm/sai/issues/44)) ([2236d63](https://github.com/steveimm/sai/commit/2236d6391d8ecf1d93162faf72f04a801dc919a1))
* keep the diff of a very long line short ([056b713](https://github.com/steveimm/sai/commit/056b713ea8c6fd80a777b9df870031df4546c22b))
* keep the key in an address out of error messages ([6b3693c](https://github.com/steveimm/sai/commit/6b3693c39c3a5b67a735edc9eadc1ca64c7632fc))
* keep the model of a session while its server is off ([#61](https://github.com/steveimm/sai/issues/61)) ([2b2a79e](https://github.com/steveimm/sai/commit/2b2a79e727fa0135e461026a931e36e0f468f8df))
* keep the notes and forms of a web page in web_fetch ([#50](https://github.com/steveimm/sai/issues/50)) ([bfcfbb7](https://github.com/steveimm/sai/commit/bfcfbb74b5d099c8e20b022706c46985f0fc72e5))
* keep the old content of a file when a change cannot be written ([#54](https://github.com/steveimm/sai/issues/54)) ([056b713](https://github.com/steveimm/sai/commit/056b713ea8c6fd80a777b9df870031df4546c22b))
* keep the path of an image as text for a model without images ([d7dee87](https://github.com/steveimm/sai/commit/d7dee8752d5126be6632cfdee357a9e8ac0892b8))
* keep the prompt when only the room for the answer is too large ([#70](https://github.com/steveimm/sai/issues/70)) ([daf968c](https://github.com/steveimm/sai/commit/daf968c8c0e860f2badf609d946680a816534cba))
* keep the text behind a completed command or file ([ce87f6c](https://github.com/steveimm/sai/commit/ce87f6c9c37a34224f48b9a43093cec0cd97626e))
* keep the text of ctrl+g when the editor ends with an error ([81c48c0](https://github.com/steveimm/sai/commit/81c48c0c5a532138d9608c619df0e3429d02b0a8))
* keep the text that had arrived when a response fails ([a49d7f6](https://github.com/steveimm/sai/commit/a49d7f67f8ed8d228470be987cdf1b752ce579ac))
* keep typing fast while a command prints ([14ad352](https://github.com/steveimm/sai/commit/14ad3524eefd34e6fb5105c15a3b7f371aa0e850))
* keep typing fast while an answer with code in a list arrives ([8607c95](https://github.com/steveimm/sai/commit/8607c950341a2793937d0581360119db615be09f))
* keep what is typed while sai starts ([8cce360](https://github.com/steveimm/sai/commit/8cce360a6a82f8981fb6ca6eda7fb51cdccbdea7))
* leave out empty arguments that an MCP tool does not accept ([d7a54f5](https://github.com/steveimm/sai/commit/d7a54f5910046e4d70fd22303e9aff3d819e82f4))
* leave out images of MCP tools that model servers do not accept ([6b3693c](https://github.com/steveimm/sai/commit/6b3693c39c3a5b67a735edc9eadc1ca64c7632fc))
* leave out pictures that a web page has as text ([bfcfbb7](https://github.com/steveimm/sai/commit/bfcfbb74b5d099c8e20b022706c46985f0fc72e5))
* leave shell mode with esc ([37d4cb0](https://github.com/steveimm/sai/commit/37d4cb0616ec2ef887967f62a38d383a4eca39fe))
* let results wait for the next message after /tree ([3d93a06](https://github.com/steveimm/sai/commit/3d93a06f067a90de9d53f1d1cf133faf64d12aeb))
* limit the memory that grep and edit need for large files ([8607c95](https://github.com/steveimm/sai/commit/8607c950341a2793937d0581360119db615be09f))
* list a session that could not be saved at first ([2b2a79e](https://github.com/steveimm/sai/commit/2b2a79e727fa0135e461026a931e36e0f468f8df))
* name a key or header that cannot be sent instead of waiting ([#60](https://github.com/steveimm/sai/issues/60)) ([0736901](https://github.com/steveimm/sai/commit/07369013c5a68e26626d7294ecf00af5a1fbd453))
* name a skill that is hidden by one with the same name ([14e2ef6](https://github.com/steveimm/sai/commit/14e2ef65661ef446a7587d8cdf1b036a91a78a3e))
* name the files that grep and find may not read ([#72](https://github.com/steveimm/sai/issues/72)) ([9a95c21](https://github.com/steveimm/sai/commit/9a95c217ff150b61ca15d0a626e0d7d31e4d59db))
* never approve a call with a key pressed before the question ([d7dee87](https://github.com/steveimm/sai/commit/d7dee8752d5126be6632cfdee357a9e8ac0892b8))
* never run more than four subagents at once ([437212e](https://github.com/steveimm/sai/commit/437212e391286d7b4968f3155df6ca94a97f8268))
* notice when an MCP server has crashed ([d7a54f5](https://github.com/steveimm/sai/commit/d7a54f5910046e4d70fd22303e9aff3d819e82f4))
* paste with ctrl+v while sai asks for approval ([d7dee87](https://github.com/steveimm/sai/commit/d7dee8752d5126be6632cfdee357a9e8ac0892b8))
* read folders with more than 500 entries in parts ([bec94c4](https://github.com/steveimm/sai/commit/bec94c4686c707533d1a389b3703c4a5ba2f1298))
* refuse a model that config.toml describes twice ([14e2ef6](https://github.com/steveimm/sai/commit/14e2ef65661ef446a7587d8cdf1b036a91a78a3e))
* remove emoji and Thai letters completely when text moves ([#59](https://github.com/steveimm/sai/issues/59)) ([8cce360](https://github.com/steveimm/sai/commit/8cce360a6a82f8981fb6ca6eda7fb51cdccbdea7))
* replace $effort and $thinking inside lists of extra_body ([6536c3d](https://github.com/steveimm/sai/commit/6536c3db90c7b8eb4ea8ec86d89cca02a228dace))
* run /clear and /exit also when a skill has a similar name ([ce87f6c](https://github.com/steveimm/sai/commit/ce87f6c9c37a34224f48b9a43093cec0cd97626e))
* say "Copied" only when the text is on the clipboard ([81c48c0](https://github.com/steveimm/sai/commit/81c48c0c5a532138d9608c619df0e3429d02b0a8))
* say that a ! command in the background still runs ([aa78984](https://github.com/steveimm/sai/commit/aa78984b1e0ec743591ae9d2540dc4344c50e2dc))
* say when a side question is too long ([daf968c](https://github.com/steveimm/sai/commit/daf968c8c0e860f2badf609d946680a816534cba))
* say when grep or find cannot read a file or folder ([#42](https://github.com/steveimm/sai/issues/42)) ([bec94c4](https://github.com/steveimm/sai/commit/bec94c4686c707533d1a389b3703c4a5ba2f1298))
* say why sai update fails ([f6abc8c](https://github.com/steveimm/sai/commit/f6abc8c24d371d37c6bfa53b439bd0e968347651))
* select a whole address with a double click when it is wrapped ([7e45c3f](https://github.com/steveimm/sai/commit/7e45c3f10d8358c8df7f025d05a13c3d667398f9))
* send a message that follows esc right away ([#55](https://github.com/steveimm/sai/issues/55)) ([3d93a06](https://github.com/steveimm/sai/commit/3d93a06f067a90de9d53f1d1cf133faf64d12aeb))
* show all hidden characters in the question about a call ([#45](https://github.com/steveimm/sai/issues/45)) ([7551db7](https://github.com/steveimm/sai/commit/7551db7d515d653833d93c7cba94eb7839142bce))
* show formulas and products correctly while an answer arrives ([51065d5](https://github.com/steveimm/sai/commit/51065d55f3cf2ab9535127494b788855d6ec9995))
* show long lines of opened calls in full ([14ad352](https://github.com/steveimm/sai/commit/14ad3524eefd34e6fb5105c15a3b7f371aa0e850))
* show only one ! while a shell command is typed ([#47](https://github.com/steveimm/sai/issues/47)) ([37d4cb0](https://github.com/steveimm/sai/commit/37d4cb0616ec2ef887967f62a38d383a4eca39fe))
* show progress lines that end with a carriage return ([aa78984](https://github.com/steveimm/sai/commit/aa78984b1e0ec743591ae9d2540dc4344c50e2dc))
* show the result of /recap and /compact when a subagent is on screen ([2236d63](https://github.com/steveimm/sai/commit/2236d6391d8ecf1d93162faf72f04a801dc919a1))
* show the selected item of a list also in a low window ([2236d63](https://github.com/steveimm/sai/commit/2236d6391d8ecf1d93162faf72f04a801dc919a1))
* show where a link leads before a file is changed through it ([7551db7](https://github.com/steveimm/sai/commit/7551db7d515d653833d93c7cba94eb7839142bce))
* skip AGENTS.md files that are devices or larger than 10 MB ([11333f0](https://github.com/steveimm/sai/commit/11333f018d6c15870601557c2c54a4b9dcea3afe))
* start a new session with an MCP server also after a failed try ([#43](https://github.com/steveimm/sai/issues/43)) ([6b3693c](https://github.com/steveimm/sai/commit/6b3693c39c3a5b67a735edc9eadc1ca64c7632fc))
* start an MCP server again with r in /mcp ([#64](https://github.com/steveimm/sai/issues/64)) ([d7a54f5](https://github.com/steveimm/sai/commit/d7a54f5910046e4d70fd22303e9aff3d819e82f4))
* start without waiting for servers that are not needed ([#73](https://github.com/steveimm/sai/issues/73)) ([83298b2](https://github.com/steveimm/sai/commit/83298b20c78b0a8936cdd4dc6dd00606390450bb))
* stop all processes of a command, also those under timeout ([#57](https://github.com/steveimm/sai/issues/57)) ([aa78984](https://github.com/steveimm/sai/commit/aa78984b1e0ec743591ae9d2540dc4344c50e2dc))
* summarize the whole conversation when it still fits ([437212e](https://github.com/steveimm/sai/commit/437212e391286d7b4968f3155df6ca94a97f8268))
* try again after a rate limit that links to a billing page ([0736901](https://github.com/steveimm/sai/commit/07369013c5a68e26626d7294ecf00af5a1fbd453))
* try again when a rate limit names a short wait ([a49d7f6](https://github.com/steveimm/sai/commit/a49d7f67f8ed8d228470be987cdf1b752ce579ac))
* use nothing of ~/.sai when SAI_HOME names another folder ([#49](https://github.com/steveimm/sai/issues/49)) ([11333f0](https://github.com/steveimm/sai/commit/11333f018d6c15870601557c2c54a4b9dcea3afe))
* use skills from folders whose names have spaces ([7551db7](https://github.com/steveimm/sai/commit/7551db7d515d653833d93c7cba94eb7839142bce))
* use the model of -m for a session from the list of --resume ([f6abc8c](https://github.com/steveimm/sai/commit/f6abc8c24d371d37c6bfa53b439bd0e968347651))
* wait for the model that checks calls in auto mode ([#65](https://github.com/steveimm/sai/issues/65)) ([14e2ef6](https://github.com/steveimm/sai/commit/14e2ef65661ef446a7587d8cdf1b036a91a78a3e))
* warn only once that a session is not being saved ([2045031](https://github.com/steveimm/sai/commit/2045031b1179b8d63d349ae3c5602b55e4ced6b7))
* work with servers that refuse stream_options ([a49d7f6](https://github.com/steveimm/sai/commit/a49d7f67f8ed8d228470be987cdf1b752ce579ac))

## [1.2.0](https://github.com/steveimm/sai/compare/v1.1.0...v1.2.0) (2026-12-23)


### Features

* a model can have a name that is shown instead of its ID ([ade9273](https://github.com/steveimm/sai/commit/ade92732509bf16e083c45946dd77771a0ce8a83))
* add a model and its server with /provider ([#29](https://github.com/steveimm/sai/issues/29)) ([ade9273](https://github.com/steveimm/sai/commit/ade92732509bf16e083c45946dd77771a0ce8a83))
* keep the skills that come with sai in ~/.sai/skills ([#24](https://github.com/steveimm/sai/issues/24)) ([d0a4d4a](https://github.com/steveimm/sai/commit/d0a4d4a7bbfa21ffd58313155f73326cb8033e5d))
* leave a margin on the left, as wide as the one on the right ([#25](https://github.com/steveimm/sai/issues/25)) ([ad4b600](https://github.com/steveimm/sai/commit/ad4b6004f76041cb4fe7ab71f797b534d9381c20))
* name the skills and MCP servers in the header ([#26](https://github.com/steveimm/sai/issues/26)) ([32c0e0e](https://github.com/steveimm/sai/commit/32c0e0e1a0604eac45d4bf9bf1a37138a289e6e4))
* search in /help ([#28](https://github.com/steveimm/sai/issues/28)) ([46785ac](https://github.com/steveimm/sai/commit/46785ac18e310057976845af8a1ebb90b655b72b))
* show the limits of the Claude plan ([#37](https://github.com/steveimm/sai/issues/37)) ([15d5409](https://github.com/steveimm/sai/commit/15d540976a1385c3cf0b07722a4cb3ac02e84a87))
* show what a session has cost ([#36](https://github.com/steveimm/sai/issues/36)) ([81ec9ca](https://github.com/steveimm/sai/commit/81ec9cae56517cae722631967df6905d08eb3394))
* use the models of Claude Code with /provider claude-code ([#33](https://github.com/steveimm/sai/issues/33)) ([dafc012](https://github.com/steveimm/sai/commit/dafc0120ddeb9ff63f840221a353605caf021795))
* wait with background tasks instead of sleep ([#23](https://github.com/steveimm/sai/issues/23)) ([0b00f17](https://github.com/steveimm/sai/commit/0b00f1708ef5c94fd2dfaeae502bef7e9025dc4b))


### Bug Fixes

* start sai -p without waiting for servers that it does not use ([#34](https://github.com/steveimm/sai/issues/34)) ([6b48a37](https://github.com/steveimm/sai/commit/6b48a379cc74bda90f84f04cd45bce9445ff4fa6))

## [1.1.0](https://github.com/steveimm/sai/compare/v1.0.0...v1.1.0) (2026-12-23)


### Features

* blink the icon of a running tool call ([#4](https://github.com/steveimm/sai/issues/4)) ([e14cd6e](https://github.com/steveimm/sai/commit/e14cd6ef7ed7c04d3d2bb2bdebeb7535b404445c))
* close open details with a click anywhere in them ([f684eb3](https://github.com/steveimm/sai/commit/f684eb3beb55b46009699325f5a2d4c05bb76ac6))
* close the pinned message with ctrl+d ([#5](https://github.com/steveimm/sai/issues/5)) ([5ab61f6](https://github.com/steveimm/sai/commit/5ab61f6fe744718024c7e6485554c681971f0a64))
* go back and branch with /tree, which replaces /fork and /rewind ([#8](https://github.com/steveimm/sai/issues/8)) ([1629b9e](https://github.com/steveimm/sai/commit/1629b9e740c155c30303ed214226785523e1b974))
* load a changed configuration with /reload ([#20](https://github.com/steveimm/sai/issues/20)) ([abcc982](https://github.com/steveimm/sai/commit/abcc9820e22acc10ba09477940ac672cd26443f6))
* load MCP tools on demand with tool_search ([#18](https://github.com/steveimm/sai/issues/18)) ([2fc17ab](https://github.com/steveimm/sai/commit/2fc17ab1dd9cda44fc491e6f7bc14b66eceef70b))
* name a session with /rename ([#17](https://github.com/steveimm/sai/issues/17)) ([74e7eda](https://github.com/steveimm/sai/commit/74e7edafe1d1923079b8c93ab6ee6a91c06408d8))
* ship the coding rules as the skill coding instead of in every prompt ([#9](https://github.com/steveimm/sai/issues/9)) ([68d6bc5](https://github.com/steveimm/sai/commit/68d6bc550927f73a40b7d89166dc4ba0efe57d5f))
* show a larger logo in shades of blue ([#19](https://github.com/steveimm/sai/issues/19)) ([a719db2](https://github.com/steveimm/sai/commit/a719db28bd527404f5ee11c0b6303610981faa19))
* show in the input box what can follow a command ([#15](https://github.com/steveimm/sai/issues/15)) ([1b88d6e](https://github.com/steveimm/sai/commit/1b88d6e583e675c6319284a3f481c8c9a463ad28))
* show or hide thinking with ctrl+t ([#12](https://github.com/steveimm/sai/issues/12)) ([712150d](https://github.com/steveimm/sai/commit/712150d94028fb29bdc2ae1023d65ecb07f257e5))
* summarize the session with /recap ([#13](https://github.com/steveimm/sai/issues/13)) ([cbe464d](https://github.com/steveimm/sai/commit/cbe464da668873571cd3a444816c74bc60762419))
* use skills with /skill:&lt;name&gt; ([#16](https://github.com/steveimm/sai/issues/16)) ([bff6e21](https://github.com/steveimm/sai/commit/bff6e21caa7cd68a799b2c57d54e6e057607bd57))


### Bug Fixes

* keep details open that you opened while the agent works ([#7](https://github.com/steveimm/sai/issues/7)) ([f684eb3](https://github.com/steveimm/sai/commit/f684eb3beb55b46009699325f5a2d4c05bb76ac6))
* keep the header at the top of continued sessions ([#6](https://github.com/steveimm/sai/issues/6)) ([854ef54](https://github.com/steveimm/sai/commit/854ef54045f32a078c9980695d6e9573800067cd))
* show headings without their number signs ([#3](https://github.com/steveimm/sai/issues/3)) ([cf77ff8](https://github.com/steveimm/sai/commit/cf77ff87fad3682421a84bf240b5d7d1859153cf))

## 1.0.0 (2026-12-23)

### Features

**Models**

- Works with any OpenAI-compatible Chat Completions endpoint, and asks it which models it has.
- `/model` and `/effort` change the model and how much it thinks, also with **ctrl+l** and **shift+tab**.
- Long conversations are summarized before they fill the context window. `/compact` does it at any time.
- `/usage` shows what fills the context window, and the requests and tokens of the session by model.

**Tools**

- `read`, `grep`, `find`, `bash`, `edit`, `write`, `web_search` and `web_fetch`.
- Reads, searches and commands of one response run at the same time.
- Subagents work on their own tasks in the background, with transcripts that you can open.
- Background commands, watchers and reminders. **alt+b** moves a running command to the background.
- MCP servers over stdio and HTTP, from the `mcp.json` files of the project and of the user.
- `AGENTS.md` files and skills, and `/skills` to see which skills were found.
- Permission modes yolo, manual and auto, where auto asks a classifier model first.

**Interface**

- Full screen with markdown, syntax highlighting, diffs, mouse selection and a scroll bar.
- Finished calls fold into one line, such as "Read 2 files, ran 1 command".
- `/btw` asks side questions in a panel while the agent works. `/pin` keeps a message in the same panel.
- Messages that you send while the agent works wait in a queue.
- `!` runs a command yourself, `@` completes files, and images can be pasted.
- The input remembers what you typed in each folder.

**Sessions**

- Every session is saved. `sai -c` and `sai --resume` continue one.
- `/rewind` goes back to an earlier message, `/fork` continues in a copy, and `/cd` continues in another folder.

**Scripts and setup**

- `sai -p` answers one prompt without the interface.
- The agent can answer questions about sai and set it up.
- An install script for Linux and macOS on Apple Silicon, and `sai update`.
