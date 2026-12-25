# `cmake -D APP=<subcheck-qt> (-D SAYS=<line> | -D EXPECT_NO_ERROR=ON) [-D ARGS=<arguments>]
# [-D DIR=<dir>] -P app_starts.cmake`, offscreen, in the store CTest names, not the user's.
# In SAYS mode, main.cpp's wiring holds if the app writes SAYS on stderr and stays running in its
# fatal dialog until stopped. In EXPECT_NO_ERROR mode, the app stays running cleanly in its empty
# welcome state until stopped and writes no `subcheck-qt: ` fatal line on stderr. DIR, made if it
# is not there, holds a store of the test's own, so that the store's directory exists. <E9> in ARGS
# is that byte alone, Latin-1's é and not UTF-8, which CTest's own files cannot carry.
if(NOT APP)
    message(FATAL_ERROR "app_starts.cmake: APP is not set")
endif()
if(EXPECT_NO_ERROR AND SAYS)
    message(FATAL_ERROR "app_starts.cmake: set either SAYS or EXPECT_NO_ERROR, not both")
endif()
if(NOT EXPECT_NO_ERROR AND NOT SAYS)
    message(FATAL_ERROR "app_starts.cmake: SAYS is not set")
endif()
if(DIR)
    file(MAKE_DIRECTORY "${DIR}")
endif()
string(ASCII 233 latin1)
string(REPLACE "<E9>" "${latin1}" ARGS "${ARGS}")
execute_process(COMMAND "${APP}" ${ARGS} TIMEOUT 5 RESULT_VARIABLE status ERROR_VARIABLE err)
if(NOT status MATCHES "timeout")
    message(FATAL_ERROR "the app ended (${status}) before it was stopped:\n${err}")
endif()
if(EXPECT_NO_ERROR)
    string(FIND "${err}" "subcheck-qt: " fatal_at)
    if(NOT fatal_at EQUAL -1)
        message(FATAL_ERROR "the app reported an error on stderr:\n${err}")
    endif()
else()
    string(FIND "${err}" "${SAYS}\n" at)
    if(at EQUAL -1)
        message(FATAL_ERROR "the app did not say why it cannot open the view:\n${err}")
    endif()
endif()
