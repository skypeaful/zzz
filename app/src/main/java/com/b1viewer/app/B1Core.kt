package com.b1viewer.app

object B1Core {
    init {
        System.loadLibrary("b1core")
    }

    external fun nativeOpenArchive(path: String): String
    external fun nativeSearch(query: String): String
    external fun nativeGetSearchState(): String
    external fun nativeClearSearch(): String
    external fun nativeExtract(destDir: String, idsJson: String): String
    external fun nativeAddFiles(pathsJson: String, useLzma: Boolean): String
    external fun nativeDeleteEntries(idsJson: String): String
}
