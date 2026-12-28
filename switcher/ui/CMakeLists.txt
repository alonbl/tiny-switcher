get_target_property(build_info build-info TINY_SWITCHER_BUILD_INFO)
set(swift_binary "${CMAKE_BINARY_DIR}/swift/tiny-switcher-ui")
set(
	ui_runtime_sources
		"${CMAKE_CURRENT_SOURCE_DIR}/Protocol.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/Transport.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/FaviconImages.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/WindowCard.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/Capture.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/LoginItem.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/MenuBar.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/Overlay.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/PreviewScheduler.swift"
		"${CMAKE_CURRENT_SOURCE_DIR}/TinySwitcherUI.swift"
)
set(
	ui_sources
		${ui_runtime_sources}
		"${build_info}"
)
set(ui_main "${CMAKE_CURRENT_SOURCE_DIR}/Main.swift")

tiny_switcher_build_swift(
	TARGET swift-ui
	OUTPUT_BINARY "${swift_binary}"
	SOURCES
		${ui_sources}
		"${ui_main}"
)
add_dependencies(swift-ui build-info)
set_target_properties(
	swift-ui
	PROPERTIES
		TINY_SWITCHER_UI_BINARY "${swift_binary}"
		TINY_SWITCHER_UI_SOURCES "${ui_sources}"
)
add_custom_target(
	swift-style
	COMMAND
		"${XCRUN}"
			swift-format format --in-place
			${ui_runtime_sources} "${ui_main}"
	VERBATIM
)
add_custom_target(
	swift-style-check
	COMMAND
		"${XCRUN}"
			swift-format lint --strict
			${ui_runtime_sources} "${ui_main}"
	VERBATIM
)
