get_target_property(ui_sources swift-ui TINY_SWITCHER_UI_SOURCES)
set(
	unit_sources
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/Main.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/ControllerAssertions.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/FaviconAssertions.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/MenuBarAssertions.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/OverlayAssertions.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/PreviewSchedulerAssertions.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/WindowCardAssertions.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/ProtocolAssertions.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/TransportAssertions.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/Fixtures.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/CaptureAssertions.swift"
)
set(
	capture_sources
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/CaptureMain.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/ui/CaptureAssertions.swift"
)
set(unit_binary "${CMAKE_CURRENT_BINARY_DIR}/tiny-switcher-ui-tests")
set(capture_binary "${CMAKE_CURRENT_BINARY_DIR}/tiny-switcher-capture-tests")
set(capture_bundle "${CMAKE_CURRENT_BINARY_DIR}/tiny-switcher-capture-tests.app")

tiny_switcher_build_swift(
	TARGET swift-tests
	OUTPUT_BINARY "${unit_binary}"
	SOURCES
		${ui_sources}
		${unit_sources}
)
tiny_switcher_build_swift(
	TARGET swift-capture-tests
	OUTPUT_BINARY "${capture_binary}"
	SOURCES
		${ui_sources}
		${capture_sources}
)
add_dependencies(swift-tests build-info)
set_property(TARGET swift-tests PROPERTY TINY_SWITCHER_FIXTURE "${unit_binary}")
add_dependencies(swift-capture-tests build-info)
configure_file(capture-Info.plist.in capture-Info.plist @ONLY)
tiny_switcher_bundle(
	TARGET capture-test-app
	BUNDLE "${capture_bundle}"
	EXECUTABLE "${capture_binary}"
	INFO_PLIST "${CMAKE_CURRENT_BINARY_DIR}/capture-Info.plist"
	DEPENDENCIES
		swift-capture-tests
)
# Local P12 signing uses one temporary Keychain operation at a time.
add_dependencies(capture-test-app app)
add_custom_target(
	swift-check
	COMMAND
		"${unit_binary}"
	DEPENDS
		swift-tests
	VERBATIM
)
add_custom_target(
	test-style
	COMMAND
		"${XCRUN}"
			swift-format format --in-place
			${unit_sources} "${CMAKE_CURRENT_SOURCE_DIR}/ui/CaptureMain.swift"
	VERBATIM
)
add_custom_target(
	test-style-check
	COMMAND
		"${XCRUN}"
			swift-format lint --strict
			${unit_sources} "${CMAKE_CURRENT_SOURCE_DIR}/ui/CaptureMain.swift"
	VERBATIM
)
tiny_switcher_build_rust(
	TARGET process-fixtures
	PACKAGE tiny-switcher-test-fixtures
	BINARIES
		tiny-switcher-guard-fixture
		tiny-switcher-ui-fixture
)
add_custom_target(
	hotkey-guard-fixture
	DEPENDS
		process-fixtures
)
add_custom_target(
	ui-fixture
	DEPENDS
		process-fixtures
)
tiny_switcher_check_rust(TARGET rust-check)
add_custom_target(
	tools-check
	COMMAND
		${CARGO_ENV_COMMAND}
			"TINY_SWITCHER_TEST_DIRECTORY=${CMAKE_BINARY_DIR}"
			--
		"${CARGO}"
			test
			--locked
			--package tiny-switcher-tools
			--profile "${CARGO_PROFILE}"
			--target-dir "${CARGO_TARGET_DIRECTORY}"
	DEPENDS
		rust-style-check
	WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
	VERBATIM
	USES_TERMINAL
)
add_custom_target(
	switching-check
	COMMAND
		${CARGO_ENV_COMMAND}
			"TINY_SWITCHER_TEST_OVERLAY=$<TARGET_PROPERTY:swift-tests,TINY_SWITCHER_FIXTURE>"
			"TINY_SWITCHER_TEST_UI_FIXTURE=${CARGO_BINARY_DIRECTORY}/tiny-switcher-ui-fixture"
			"TINY_SWITCHER_TEST_DIRECTORY=${CMAKE_BINARY_DIR}"
			--
		"${CARGO}"
			test
			--locked
			--package tiny-switcher
			--lib
			--profile "${CARGO_PROFILE}"
			--target-dir "${CARGO_TARGET_DIRECTORY}"
			-- app:: model:: input:: hotkeys:: native::
			ui::tests::protocol::layout_protocol
			ui::tests::protocol::mouse_protocol
			ui::tests::protocol::runtime_commands
			ui::tests::protocol::oversized_snapshot
	DEPENDS
		rust-style-check
		ui-fixture
		swift-tests
	WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
	VERBATIM
	USES_TERMINAL
)
tiny_switcher_build_rust(
	TARGET compatibility-fixture
	PACKAGE tiny-switcher-test-fixtures
	BINARIES
		tiny-switcher-compatibility-fixture
)
add_custom_target(
	compatibility-check
	COMMAND
		"${CARGO_BINARY_DIRECTORY}/tiny-switcher-compatibility-fixture"
			"$<TARGET_PROPERTY:app,TINY_SWITCHER_BUNDLE>"
	DEPENDS
		app
		compatibility-fixture
	VERBATIM
)
add_dependencies(rust-check rust-style-check app hotkey-guard-fixture ui-fixture swift-tests)
add_custom_target(
	check
	DEPENDS
		rust-check
		swift-check
		style-check
		capture-test-app
)
find_program(OPEN open REQUIRED)
add_custom_target(
	capture-check
	COMMAND
		"${CMAKE_COMMAND}"
			-E rm -f "${CMAKE_BINARY_DIR}/capture-result.log"
	COMMAND
		"${OPEN}"
			-n
			-W
			--stdout "${CMAKE_BINARY_DIR}/capture-result.log"
			--stderr "${CMAKE_BINARY_DIR}/capture-errors.log"
			"${capture_bundle}"
	COMMAND
		"${CMAKE_COMMAND}"
			"-DRESULT_LOG=${CMAKE_BINARY_DIR}/capture-result.log"
			"-DERROR_LOG=${CMAKE_BINARY_DIR}/capture-errors.log"
			-P "${CMAKE_SOURCE_DIR}/cmake/tiny-switcher-check-capture.cmake"
	DEPENDS
		capture-test-app
	VERBATIM
	USES_TERMINAL
)
