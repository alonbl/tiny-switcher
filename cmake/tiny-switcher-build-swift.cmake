function(tiny_switcher_build_swift_setup)
	find_program(XCRUN xcrun REQUIRED)
	execute_process(
		COMMAND
			"${XCRUN}"
				--find swiftc
		OUTPUT_VARIABLE compiler
		OUTPUT_STRIP_TRAILING_WHITESPACE
		COMMAND_ERROR_IS_FATAL ANY
	)
	set(SWIFTC "${compiler}" PARENT_SCOPE)
	execute_process(
		COMMAND
			"${XCRUN}"
				--sdk macosx
				--show-sdk-path
		OUTPUT_VARIABLE sdk
		OUTPUT_STRIP_TRAILING_WHITESPACE
		COMMAND_ERROR_IS_FATAL ANY
	)
	set(MACOS_SDK "${sdk}" PARENT_SCOPE)
	if(CMAKE_BUILD_TYPE STREQUAL "Release")
		set(SWIFT_OPTIMIZATION -O PARENT_SCOPE)
	else()
		set(SWIFT_OPTIMIZATION -Onone PARENT_SCOPE)
	endif()
endfunction()

function(tiny_switcher_build_swift)
	cmake_parse_arguments(
		PARSE_ARGV 0
		ARG
		""
		"TARGET;OUTPUT_BINARY"
		"SOURCES"
	)
	if(NOT ARG_TARGET OR NOT ARG_OUTPUT_BINARY OR NOT ARG_SOURCES OR ARG_UNPARSED_ARGUMENTS)
		message(FATAL_ERROR "tiny_switcher_build_swift requires TARGET, OUTPUT_BINARY and SOURCES")
	endif()
	get_filename_component(output_directory "${ARG_OUTPUT_BINARY}" DIRECTORY)
	set(target_triple "${CMAKE_HOST_SYSTEM_PROCESSOR}-apple-macosx${TINY_SWITCHER_MACOS_MINIMUM}")
	file(
		GENERATE
		OUTPUT "${ARG_OUTPUT_BINARY}.config"
		CONTENT "${SWIFTC}\n${MACOS_SDK}\n${SWIFT_OPTIMIZATION}\n${target_triple}\n${ARG_SOURCES}\n"
	)
	add_custom_command(
		OUTPUT
			"${ARG_OUTPUT_BINARY}"
		COMMAND
			"${CMAKE_COMMAND}"
				-E make_directory "${output_directory}"
		COMMAND
			"${SWIFTC}"
				-parse-as-library
				-swift-version 6
				-warnings-as-errors
				-sdk "${MACOS_SDK}"
				-target "${target_triple}"
				${SWIFT_OPTIMIZATION}
				-framework AppKit
				-framework ScreenCaptureKit
				-framework ServiceManagement
				-o "${ARG_OUTPUT_BINARY}"
				${ARG_SOURCES}
		DEPENDS
			${ARG_SOURCES}
			"${ARG_OUTPUT_BINARY}.config"
			"${SWIFTC}"
			"${MACOS_SDK}/SDKSettings.json"
			"${CMAKE_SOURCE_DIR}/cmake/tiny-switcher-build-swift.cmake"
		VERBATIM
	)
	add_custom_target(
		${ARG_TARGET}
		DEPENDS
			"${ARG_OUTPUT_BINARY}"
	)
endfunction()
