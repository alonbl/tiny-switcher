set(bundle "${OUTPUT_ROOT}/tiny-switcher.app")
set(executables "${bundle}/Contents/MacOS")
set(swift_binary "${CMAKE_BINARY_DIR}/swift/tiny-switcher-ui")
set(
	ui_sources
		"${CMAKE_SOURCE_DIR}/ui/src/TinySwitcherUI.swift"
		"${CMAKE_CURRENT_BINARY_DIR}/BuildInfo.swift"
)
set(ui_main "${CMAKE_SOURCE_DIR}/ui/src/Main.swift")

tiny_switcher_build_rust(
	TARGET tiny-switcher-bin
	PACKAGE tiny-switcher
	BINARY tiny-switcher
)
find_package(Git REQUIRED)
add_custom_target(
	build-info
	COMMAND
		"${CMAKE_COMMAND}"
			"-DGIT_EXECUTABLE=${GIT_EXECUTABLE}"
			"-DSOURCE_DIRECTORY=${CMAKE_SOURCE_DIR}"
			"-DOUTPUT_DIRECTORY=${CMAKE_CURRENT_BINARY_DIR}"
			"-DVERSION=${TINY_SWITCHER_VERSION}"
			"-DBUILD=${TINY_SWITCHER_BUILD}"
			-P "${CMAKE_SOURCE_DIR}/cmake/tiny-switcher-build-info.cmake"
	BYPRODUCTS
		"${CMAKE_CURRENT_BINARY_DIR}/BuildInfo.swift"
		"${CMAKE_CURRENT_BINARY_DIR}/Info.plist"
	VERBATIM
)
tiny_switcher_build_swift(
	TARGET swift-ui
	OUTPUT_BINARY "${swift_binary}"
	SOURCES
		${ui_sources}
		"${ui_main}"
)
add_dependencies(swift-ui build-info)
tiny_switcher_bundle(
	ALL
	TARGET app
	BUNDLE "${bundle}"
	EXECUTABLE "${CARGO_BINARY_DIRECTORY}/tiny-switcher"
	HELPERS
		"${swift_binary}"
	INFO_PLIST "${CMAKE_CURRENT_BINARY_DIR}/Info.plist"
	DEPENDENCIES
		tiny-switcher-bin
		swift-ui
		build-info
)
set_target_properties(
	app
	PROPERTIES
		TINY_SWITCHER_UI "${executables}/tiny-switcher-ui"
		TINY_SWITCHER_BUNDLE "${bundle}"
		TINY_SWITCHER_UI_SOURCES "${ui_sources}"
)
add_custom_target(
	swift-style
	COMMAND
		"${XCRUN}"
			swift-format format --in-place
			"${CMAKE_SOURCE_DIR}/ui/src/TinySwitcherUI.swift" "${ui_main}"
	VERBATIM
)
add_custom_target(
	swift-style-check
	COMMAND
		"${XCRUN}"
			swift-format lint --strict
			"${CMAKE_SOURCE_DIR}/ui/src/TinySwitcherUI.swift" "${ui_main}"
	VERBATIM
)

find_program(DITTO ditto REQUIRED)
find_program(OPEN open REQUIRED)
set(
	archive
	"${OUTPUT_ROOT}/tiny-switcher-${TINY_SWITCHER_VERSION}-${TINY_SWITCHER_BUILD}-${CMAKE_HOST_SYSTEM_PROCESSOR}.zip"
)
add_custom_target(
	package
	COMMAND
		"${DITTO}"
			-c -k --sequesterRsrc --keepParent
			"${bundle}" "${archive}"
	BYPRODUCTS
		"${archive}"
	DEPENDS
		app
	VERBATIM
)

configure_file(
	"${CMAKE_SOURCE_DIR}/cmake/tiny-switcher-install.cmake.in"
	"${CMAKE_CURRENT_BINARY_DIR}/install-bundle.cmake"
	@ONLY
)
install(
	SCRIPT "${CMAKE_CURRENT_BINARY_DIR}/install-bundle.cmake"
)
# The install script invokes the utility even with an external signing identity.
add_dependencies(app tiny-switcher-tools-bin)
add_custom_target(
	uninstall
	COMMAND
		"${CARGO_BINARY_DIRECTORY}/tiny-switcher-tools"
			--uninstall-bundle "${CMAKE_INSTALL_PREFIX}"
	DEPENDS
		tiny-switcher-tools-bin
	VERBATIM
	USES_TERMINAL
)
add_custom_target(
	run
	COMMAND
		"${OPEN}"
			-W
			--stdout "${CMAKE_BINARY_DIR}/tiny-switcher-output.log"
			--stderr "${CMAKE_BINARY_DIR}/tiny-switcher.log"
			"${CMAKE_INSTALL_PREFIX}/tiny-switcher.app"
	VERBATIM
	USES_TERMINAL
)
