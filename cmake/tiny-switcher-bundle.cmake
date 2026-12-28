function(tiny_switcher_bundle_setup)
	find_program(CODESIGN codesign REQUIRED)
	set(CODESIGN "${CODESIGN}" PARENT_SCOPE)
	set(
		SIGNING_IDENTITY "" CACHE STRING
		"Empty uses the local P12; a name/hash uses Keychain signing; '-' opts into ad-hoc signing"
	)
	set(SIGNING_KEYCHAIN "" CACHE FILEPATH "Optional keychain containing the signing identity")
	if(SIGNING_KEYCHAIN AND SIGNING_IDENTITY STREQUAL "")
		message(FATAL_ERROR "SIGNING_KEYCHAIN requires an explicit SIGNING_IDENTITY")
	endif()
	set(SIGNING_DIRECTORY "${CMAKE_BINARY_DIR}/signing" PARENT_SCOPE)
endfunction()

function(tiny_switcher_bundle)
	cmake_parse_arguments(
		PARSE_ARGV 0
		ARG
		"ALL"
		"TARGET;BUNDLE;EXECUTABLE;INFO_PLIST"
		"HELPERS;RESOURCES;DEPENDENCIES"
	)
	if(NOT ARG_TARGET OR NOT ARG_BUNDLE OR NOT ARG_EXECUTABLE OR NOT ARG_INFO_PLIST OR ARG_UNPARSED_ARGUMENTS)
		message(FATAL_ERROR "tiny_switcher_bundle requires TARGET, BUNDLE, EXECUTABLE and INFO_PLIST")
	endif()
	cmake_path(IS_PREFIX CMAKE_BINARY_DIR "${ARG_BUNDLE}" NORMALIZE inside_build)
	if(NOT inside_build)
		message(FATAL_ERROR "Generated bundles must stay inside the build directory")
	endif()
	set(executables "${ARG_BUNDLE}/Contents/MacOS")
	get_filename_component(bundle_name "${ARG_BUNDLE}" NAME)
	set(staged "${CMAKE_CURRENT_BINARY_DIR}/${ARG_TARGET}-stage/${bundle_name}")
	set_property(
		DIRECTORY
		APPEND PROPERTY ADDITIONAL_CLEAN_FILES
			"${staged}"
	)
	set(stamp "${CMAKE_CURRENT_BINARY_DIR}/${ARG_TARGET}.stamp")
	set(
		outputs
			"${stamp}"
			"${ARG_BUNDLE}/Contents/Info.plist"
			"${ARG_BUNDLE}/Contents/_CodeSignature/CodeResources"
	)
	foreach(source IN ITEMS "${ARG_EXECUTABLE}" ${ARG_HELPERS})
		get_filename_component(name "${source}" NAME)
		list(APPEND outputs "${executables}/${name}")
	endforeach()
	set(resource_commands)
	if(ARG_RESOURCES)
		list(
			APPEND resource_commands
			COMMAND
				"${CMAKE_COMMAND}"
					-E make_directory "${staged}/Contents/Resources"
		)
		foreach(resource IN LISTS ARG_RESOURCES)
			get_filename_component(name "${resource}" NAME)
			list(APPEND outputs "${ARG_BUNDLE}/Contents/Resources/${name}")
			list(
				APPEND resource_commands
				COMMAND
					"${CMAKE_COMMAND}"
						-E copy "${resource}" "${staged}/Contents/Resources/${name}"
			)
		endforeach()
	endif()
	set(helper_names)
	get_filename_component(executable_name "${ARG_EXECUTABLE}" NAME)
	foreach(helper IN LISTS ARG_HELPERS)
		get_filename_component(name "${helper}" NAME)
		list(APPEND helper_names "${name}")
	endforeach()
	set(signing_dependencies)
	if(SIGNING_IDENTITY STREQUAL "")
		set(
			signing_dependencies
				"${SIGNING_DIRECTORY}/identity.p12"
				"${SIGNING_DIRECTORY}/password"
		)
		set(
			signing_commands
			COMMAND
				"${CARGO_BINARY_DIRECTORY}/tiny-switcher-tools"
					--sign-bundle "${SIGNING_DIRECTORY}" "${staged}" ${helper_names}
		)
	else()
		set(signing_options)
		if(SIGNING_KEYCHAIN)
			list(
				APPEND signing_options
					--keychain "${SIGNING_KEYCHAIN}"
			)
		endif()
		set(signing_commands)
		foreach(name IN LISTS helper_names)
			list(
				APPEND signing_commands
				COMMAND
					"${CODESIGN}"
						--force --options runtime ${signing_options} --sign "${SIGNING_IDENTITY}" "${staged}/Contents/MacOS/${name}"
			)
		endforeach()
		list(
			APPEND signing_commands
			COMMAND
				"${CODESIGN}"
					--force --options runtime ${signing_options} --sign "${SIGNING_IDENTITY}" "${staged}"
		)
	endif()
	file(
		GENERATE
		OUTPUT "${CMAKE_CURRENT_BINARY_DIR}/${ARG_TARGET}.config"
		CONTENT "${ARG_BUNDLE}\n${ARG_EXECUTABLE}\n${ARG_HELPERS}\n${ARG_INFO_PLIST}\n${ARG_RESOURCES}\n${SIGNING_IDENTITY}\n${SIGNING_KEYCHAIN}\n${SIGNING_DIRECTORY}\n${CODESIGN}\n"
	)
	add_custom_command(
		OUTPUT
			${outputs}
		COMMAND
			"${CMAKE_COMMAND}"
				-E rm -f "${stamp}"
		COMMAND
			"${CARGO_BINARY_DIRECTORY}/tiny-switcher-tools"
				--prepare-bundle "${CMAKE_BINARY_DIR}" "${staged}"
				"${ARG_EXECUTABLE}" "${ARG_INFO_PLIST}" ${ARG_HELPERS}
		${resource_commands}
		${signing_commands}
		COMMAND
			"${CODESIGN}"
				--verify --deep --strict "${staged}"
		COMMAND
			"${CARGO_BINARY_DIRECTORY}/tiny-switcher-tools"
				--verify-runtime "${staged}" "${executable_name}" ${helper_names}
		COMMAND
			"${CARGO_BINARY_DIRECTORY}/tiny-switcher-tools"
				--publish-bundle "${CMAKE_BINARY_DIR}" "${staged}" "${ARG_BUNDLE}"
		COMMAND
			"${CMAKE_COMMAND}"
				-E touch "${stamp}"
		DEPENDS
			${ARG_DEPENDENCIES}
			tiny-switcher-tools-bin
			"${CARGO_BINARY_DIRECTORY}/tiny-switcher-tools"
			"${ARG_EXECUTABLE}"
			${ARG_HELPERS}
			${ARG_RESOURCES}
			"${ARG_INFO_PLIST}"
			"${CMAKE_CURRENT_BINARY_DIR}/${ARG_TARGET}.config"
			"${CMAKE_CURRENT_FUNCTION_LIST_FILE}"
			"${CODESIGN}"
			${signing_dependencies}
		VERBATIM
	)
	set(default_target)
	if(ARG_ALL)
		set(default_target ALL)
	endif()
	add_custom_target(
		${ARG_TARGET} ${default_target}
		COMMAND
			"${CODESIGN}"
				--verify --deep --strict "${ARG_BUNDLE}"
		COMMAND
			"${CARGO_BINARY_DIRECTORY}/tiny-switcher-tools"
				--verify-runtime "${ARG_BUNDLE}" "${executable_name}" ${helper_names}
		DEPENDS
			${outputs}
		VERBATIM
	)
endfunction()
