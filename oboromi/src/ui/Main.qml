import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import QtQuick.Dialogs
import oboromi

ApplicationWindow {
    id: root
    visible: true
    width: 1024
    height: 612
    minimumWidth: 840
    minimumHeight: 560
    title: SessionBackend.active ? ("oboromi / " + SessionBackend.titleName) : "oboromi"
    color: "#222324"
    font.pixelSize: 14

    property int currentTab: 0 // 0 = Library, 1 = Tools
    property var selectedTitle: null
    property int selectedIndex: 0
    property bool showSessionLogs: false

    Component.onCompleted: {
        LibraryBackend.scan()
    }

    Connections {
        target: LibraryBackend
        function onLaunchRequested(title) {
            root.showSessionLogs = false
            SessionBackend.launch(
                title.name || "",
                title.format || "NRO",
                title.path || "",
                title.cover || "",
                LibraryBackend.timeout
            )
        }
        function onErrorMessageChanged() {
            if (LibraryBackend.errorMessage.length > 0) {
                errorDialog.open()
            }
        }
    }

    // ---------------------------------------------------------------------
    // Reusable styled controls matching original style.qss
    // ---------------------------------------------------------------------
    component FlatButton: Button {
        id: btn
        property bool accent: false
        property bool compact: false
        leftPadding: compact ? 10 : 14
        rightPadding: compact ? 10 : 14
        topPadding: compact ? 5 : 9
        bottomPadding: compact ? 5 : 9
        hoverEnabled: true

        contentItem: Text {
            text: btn.text
            font.pixelSize: 14
            font.weight: btn.accent ? Font.Bold : Font.Normal
            color: !btn.enabled
                   ? "#84888e"
                   : btn.accent
                     ? "#171717"
                     : "#ebebe8"
            horizontalAlignment: Text.AlignHCenter
            verticalAlignment: Text.AlignVCenter
        }

        background: Rectangle {
            radius: 0
            color: btn.accent
                   ? (btn.down ? "#a7a8a6" : btn.hovered ? "#dededb" : "#cacac6")
                   : (btn.down ? "#484a4b" : btn.hovered ? "#393a3b" : "#2c2d2e")
            border.width: 1
            border.color: btn.activeFocus
                          ? "#f6f6f4"
                          : btn.accent
                            ? "#cacac6"
                            : "#474849"
        }
    }

    component NavTab: AbstractButton {
        id: tab
        checkable: true
        hoverEnabled: true
        implicitHeight: 34
        leftPadding: 13
        rightPadding: 13
        topPadding: 5
        bottomPadding: 5

        contentItem: Text {
            text: tab.text
            font.pixelSize: 14
            color: tab.checked ? "#f0f0ee" : "#ebebe8"
            horizontalAlignment: Text.AlignHCenter
            verticalAlignment: Text.AlignVCenter
        }

        background: Rectangle {
            color: tab.checked ? "#2b2c2d" : (tab.hovered ? "#242526" : "transparent")
            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: 2
                color: tab.checked ? "#81bbd0" : "transparent"
            }
        }
    }

    component MastMenuButton: AbstractButton {
        id: mbtn
        hoverEnabled: true
        implicitHeight: 34
        leftPadding: 10
        rightPadding: 10
        topPadding: 5
        bottomPadding: 5

        contentItem: Text {
            text: mbtn.text
            font.pixelSize: 14
            color: (mbtn.hovered || mbtn.down) ? "#f6f6f4" : "#ebebe8"
            horizontalAlignment: Text.AlignHCenter
            verticalAlignment: Text.AlignVCenter
        }

        background: Rectangle {
            color: (mbtn.hovered || mbtn.down) ? "#414344" : "transparent"
        }
    }

    component DarkMenu: Menu {
        padding: 2
        background: Rectangle {
            implicitWidth: 170
            color: "#222324"
            border.color: "#474849"
            border.width: 1
        }
        delegate: MenuItem {
            id: mi
            implicitHeight: 28
            contentItem: Text {
                text: mi.text
                font.pixelSize: 14
                color: mi.highlighted ? "#f6f6f4" : "#ebebe8"
                verticalAlignment: Text.AlignVCenter
                leftPadding: 6
                rightPadding: 16
            }
            background: Rectangle {
                color: mi.highlighted ? "#414344" : "transparent"
            }
        }
    }

    Shortcut {
        sequence: "Escape"
        enabled: SessionBackend.active
        onActivated: SessionBackend.close()
    }

    Shortcut {
        sequence: "F5"
        enabled: !SessionBackend.active
        onActivated: LibraryBackend.scan()
    }

    FolderDialog {
        id: folderDialog
        title: "Choose library folder"
        onAccepted: LibraryBackend.folder = selectedFolder.toString()
    }

    FileDialog {
        id: fileDialog
        title: "Open game or homebrew"
        nameFilters: ["Games and homebrew (*.nup *.NUP *.nro *.NRO)"]
        onAccepted: LibraryBackend.openFile(selectedFile.toString())
    }

    // Main stack: normal UI vs active Session
    StackLayout {
        anchors.fill: parent
        currentIndex: SessionBackend.active ? 1 : 0

        // -----------------------------------------------------------------
        // Page 0: Top mast bar + Library / Tools
        // -----------------------------------------------------------------
        ColumnLayout {
            spacing: 0

            // Top mast bar (#191a1b + 1px solid #393a3b bottom border)
            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: 35
                color: "#191a1b"

                RowLayout {
                    anchors.fill: parent
                    anchors.rightMargin: 4
                    spacing: 0

                    NavTab {
                        text: "Library"
                        checked: root.currentTab === 0
                        onClicked: root.currentTab = 0
                    }

                    NavTab {
                        text: "Tools"
                        checked: root.currentTab === 1
                        onClicked: root.currentTab = 1
                    }

                    Item { Layout.fillWidth: true }

                    MastMenuButton {
                        text: "File"
                        onClicked: fileMenu.open()
                        DarkMenu {
                            id: fileMenu
                            y: parent.height
                            MenuItem { text: "Open file..."; onTriggered: fileDialog.open() }
                            MenuItem { text: "Choose folder..."; onTriggered: folderDialog.open() }
                            MenuItem { text: "Refresh"; onTriggered: LibraryBackend.scan() }
                            MenuItem { text: "Run NRO demo"; onTriggered: LibraryBackend.launchDemo() }
                            MenuSeparator {
                                contentItem: Rectangle {
                                    implicitHeight: 1
                                    color: "#474849"
                                }
                            }
                            MenuItem { text: "Quit"; onTriggered: Qt.quit() }
                        }
                    }

                    MastMenuButton {
                        text: "Settings"
                        onClicked: settingsDialog.open()
                    }

                    MastMenuButton {
                        text: "Help"
                        onClicked: helpMenu.open()
                        DarkMenu {
                            id: helpMenu
                            y: parent.height
                            MenuItem {
                                text: "Source code"
                                onTriggered: Qt.openUrlExternally("https://github.com/0xNikilite/oboromi")
                            }
                            MenuItem {
                                text: "About oboromi"
                                onTriggered: aboutDialog.open()
                            }
                        }
                    }
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    height: 1
                    color: "#393a3b"
                }
            }

            StackLayout {
                Layout.fillWidth: true
                Layout.fillHeight: true
                currentIndex: root.currentTab

                // ---------------------------------------------------------
                // Tab 0: Library
                // ---------------------------------------------------------
                Item {
                    ColumnLayout {
                        anchors.fill: parent
                        anchors.margins: 30
                        spacing: 16

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8
                            Label {
                                text: "library"
                                color: "#ebebe8"
                                font.pixelSize: 38
                                font.weight: Font.Bold
                            }
                            Item { Layout.fillWidth: true }
                            FlatButton {
                                text: "Refresh"
                                compact: true
                                visible: LibraryBackend.folder.length > 0
                                enabled: !LibraryBackend.scanning
                                onClicked: LibraryBackend.scan()
                            }
                            FlatButton {
                                text: "Choose folder"
                                compact: true
                                accent: true
                                onClicked: folderDialog.open()
                            }
                        }

                        // Empty library welcome state
                        Item {
                            Layout.fillWidth: true
                            Layout.fillHeight: true
                            visible: LibraryBackend.folder.length === 0

                            ColumnLayout {
                                anchors.centerIn: parent
                                width: 420
                                spacing: 10
                                Label {
                                    Layout.alignment: Qt.AlignHCenter
                                    text: "Your library is empty"
                                    color: "#ebebe8"
                                    font.pixelSize: 19
                                    font.weight: Font.Bold
                                }
                                Label {
                                    Layout.fillWidth: true
                                    text: "Choose a folder to add titles to your library."
                                    color: "#b3b4b1"
                                    font.pixelSize: 14
                                    horizontalAlignment: Text.AlignHCenter
                                    wrapMode: Text.WordWrap
                                }
                            }
                        }

                        // Search box
                        TextField {
                            Layout.fillWidth: true
                            visible: LibraryBackend.folder.length > 0
                            placeholderText: "Search by title, ID or format"
                            text: LibraryBackend.search
                            onTextChanged: LibraryBackend.search = text
                            color: "#ebebe8"
                            placeholderTextColor: "#84888e"
                            selectionColor: "#cacac6"
                            selectedTextColor: "#151515"
                            font.pixelSize: 14
                            leftPadding: 10
                            rightPadding: 10
                            topPadding: 5
                            bottomPadding: 5
                            background: Rectangle {
                                radius: 0
                                color: "#2c2d2e"
                                border.width: 1
                                border.color: parent.activeFocus ? "#f6f6f4" : "#474849"
                            }
                        }

                        // Title list
                        Rectangle {
                            Layout.fillWidth: true
                            Layout.fillHeight: true
                            visible: LibraryBackend.folder.length > 0
                            color: "#1b1c1d"
                            clip: true

                            ColumnLayout {
                                anchors.fill: parent
                                spacing: 0

                                // Header row
                                Rectangle {
                                    Layout.fillWidth: true
                                    height: 24
                                    color: "#303132"
                                    RowLayout {
                                        anchors.fill: parent
                                        anchors.leftMargin: 8
                                        anchors.rightMargin: 8
                                        spacing: 0
                                        Label {
                                            text: "TITLE"
                                            color: "#c3c4c1"
                                            font.pixelSize: 11
                                            font.weight: Font.Bold
                                            font.letterSpacing: 1
                                            Layout.fillWidth: true
                                        }
                                        Label {
                                            text: "FORMAT"
                                            color: "#c3c4c1"
                                            font.pixelSize: 11
                                            font.weight: Font.Bold
                                            font.letterSpacing: 1
                                            Layout.preferredWidth: 96
                                        }
                                        Label {
                                            text: "VERSION"
                                            color: "#c3c4c1"
                                            font.pixelSize: 11
                                            font.weight: Font.Bold
                                            font.letterSpacing: 1
                                            Layout.preferredWidth: 128
                                        }
                                    }
                                }

                                ListView {
                                    id: titleList
                                    Layout.fillWidth: true
                                    Layout.fillHeight: true
                                    model: LibraryBackend.titles
                                    clip: true
                                    ScrollBar.vertical: ScrollBar {}

                                    delegate: Rectangle {
                                        width: titleList.width
                                        height: 56
                                        color: root.selectedIndex === index
                                               ? "#414344"
                                               : mouseArea.containsMouse
                                                 ? "#303133"
                                                 : "#1b1c1d"

                                        RowLayout {
                                            anchors.fill: parent
                                            anchors.leftMargin: 8
                                            anchors.rightMargin: 8
                                            spacing: 10

                                            Image {
                                                Layout.preferredWidth: 36
                                                Layout.preferredHeight: 36
                                                source: modelData.cover || ""
                                                fillMode: Image.PreserveAspectFit
                                                visible: (modelData.cover || "").length > 0
                                            }

                                            Label {
                                                text: modelData.name || ""
                                                color: root.selectedIndex === index ? "#f6f6f4" : "#ebebe8"
                                                font.pixelSize: 14
                                                elide: Text.ElideRight
                                                Layout.fillWidth: true
                                            }

                                            Label {
                                                text: modelData.format || ""
                                                color: root.selectedIndex === index ? "#f6f6f4" : "#ebebe8"
                                                font.pixelSize: 14
                                                Layout.preferredWidth: 96
                                            }

                                            Label {
                                                text: modelData.version || ""
                                                color: root.selectedIndex === index ? "#f6f6f4" : "#ebebe8"
                                                font.pixelSize: 14
                                                elide: Text.ElideRight
                                                Layout.preferredWidth: 128
                                            }
                                        }

                                        Rectangle {
                                            anchors.left: parent.left
                                            anchors.right: parent.right
                                            anchors.bottom: parent.bottom
                                            height: 1
                                            color: "#343536"
                                        }

                                        MouseArea {
                                            id: mouseArea
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            acceptedButtons: Qt.LeftButton | Qt.RightButton
                                            onClicked: (mouse) => {
                                                root.selectedIndex = index
                                                root.selectedTitle = modelData
                                                if (mouse.button === Qt.RightButton) {
                                                    titleContextMenu.popup()
                                                }
                                            }
                                            onDoubleClicked: {
                                                root.selectedIndex = index
                                                root.showSessionLogs = false
                                                SessionBackend.launch(
                                                    modelData.name || "",
                                                    modelData.format || "NRO",
                                                    modelData.path || "",
                                                    modelData.cover || "",
                                                    LibraryBackend.timeout
                                                )
                                            }
                                        }
                                    }
                                }
                            }

                            DarkMenu {
                                id: titleContextMenu
                                MenuItem {
                                    text: "Properties..."
                                    onTriggered: propertiesDialog.open()
                                }
                            }
                        }

                        Label {
                            Layout.fillWidth: true
                            text: LibraryBackend.status
                            color: "#b3b4b1"
                            font.pixelSize: 14
                            wrapMode: Text.WordWrap
                        }
                    }
                }

                // ---------------------------------------------------------
                // Tab 1: Tools
                // ---------------------------------------------------------
                Item {
                    ColumnLayout {
                        anchors.fill: parent
                        anchors.margins: 30
                        spacing: 16

                        Label {
                            text: "tools"
                            color: "#ebebe8"
                            font.pixelSize: 38
                            font.weight: Font.Bold
                        }

                        RowLayout {
                            spacing: 8
                            FlatButton {
                                text: "Run CPU Tests"
                                enabled: !ToolsBackend.running
                                onClicked: ToolsBackend.runCpuTests()
                            }
                            FlatButton {
                                text: "Run GPU Tests"
                                enabled: !ToolsBackend.running
                                onClicked: ToolsBackend.runGpuTests()
                            }
                            FlatButton {
                                text: "Texture demo"
                                onClicked: {
                                    TextureDemoBackend.reset()
                                    textureDemoDialog.open()
                                }
                            }
                            Item { Layout.fillWidth: true }
                        }

                        Label {
                            text: "OUTPUT"
                            color: "#cacac6"
                            font.pixelSize: 12
                            font.weight: Font.Bold
                            font.letterSpacing: 2
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.fillHeight: true
                            color: "#1b1c1d"
                            border.color: "#393a3b"
                            border.width: 1

                            ColumnLayout {
                                anchors.fill: parent
                                anchors.margins: 8
                                spacing: 6

                                ListView {
                                    id: toolsLogList
                                    Layout.fillWidth: true
                                    Layout.fillHeight: true
                                    model: ToolsBackend.lines
                                    clip: true
                                    ScrollBar.vertical: ScrollBar {}
                                    onCountChanged: positionViewAtEnd()

                                    delegate: Text {
                                        width: toolsLogList.width
                                        padding: 4
                                        text: modelData.text || ""
                                        color: modelData.color || "#ebebe8"
                                        font.family: "monospace"
                                        font.pixelSize: 13
                                        wrapMode: Text.WrapAnywhere
                                    }
                                }

                                FlatButton {
                                    text: "copy results"
                                    compact: true
                                    enabled: !ToolsBackend.running && ToolsBackend.plainText.length > 0
                                    onClicked: {
                                        clipboardHelper.text = ToolsBackend.plainText
                                        clipboardHelper.selectAll()
                                        clipboardHelper.copy()
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // -----------------------------------------------------------------
        // Page 1: Active Guest Session
        // -----------------------------------------------------------------
        Rectangle {
            color: "#000000"

            ColumnLayout {
                anchors.fill: parent
                spacing: 0

                StackLayout {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    currentIndex: root.showSessionLogs ? 1 : 0

                    // Screen view
                    Item {
                        ColumnLayout {
                            anchors.centerIn: parent
                            width: 480
                            spacing: 14

                            Image {
                                Layout.alignment: Qt.AlignHCenter
                                Layout.preferredWidth: 112
                                Layout.preferredHeight: 112
                                source: SessionBackend.titleCover
                                fillMode: Image.PreserveAspectFit
                                visible: SessionBackend.titleCover.length > 0
                            }

                            Label {
                                Layout.fillWidth: true
                                text: SessionBackend.titleName
                                color: "#ebebe8"
                                font.pixelSize: 26
                                font.weight: Font.Bold
                                horizontalAlignment: Text.AlignHCenter
                                wrapMode: Text.WordWrap
                            }

                            Label {
                                Layout.fillWidth: true
                                text: SessionBackend.status
                                color: "#b3b4b1"
                                font.pixelSize: 14
                                horizontalAlignment: Text.AlignHCenter
                                wrapMode: Text.WordWrap
                            }

                            ProgressBar {
                                id: sessionProgress
                                Layout.alignment: Qt.AlignHCenter
                                Layout.preferredWidth: 320
                                Layout.preferredHeight: 4
                                indeterminate: SessionBackend.running
                                value: SessionBackend.running ? 0 : 1
                                background: Rectangle {
                                    implicitHeight: 4
                                    color: "#292b2e"
                                }
                                contentItem: Item {
                                    implicitHeight: 4
                                    Rectangle {
                                        width: sessionProgress.indeterminate ? parent.width * 0.35 : sessionProgress.visualPosition * parent.width
                                        height: parent.height
                                        color: "#81bbd0"
                                        SequentialAnimation on x {
                                            running: sessionProgress.indeterminate
                                            loops: Animation.Infinite
                                            NumberAnimation { from: 0; to: 320 * 0.65; duration: 900; easing.type: Easing.InOutQuad }
                                            NumberAnimation { from: 320 * 0.65; to: 0; duration: 900; easing.type: Easing.InOutQuad }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Logs view
                    ScrollView {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        TextArea {
                            readOnly: true
                            text: SessionBackend.output
                            color: "#ebebe8"
                            font.family: "monospace"
                            font.pixelSize: 13
                            wrapMode: TextArea.WrapAnywhere
                            padding: 10
                            background: Rectangle { color: "#1b1c1d" }
                        }
                    }
                }

                Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 48
                    color: "#222324"
                    border.color: "#393a3b"
                    border.width: 1

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        spacing: 8

                        FlatButton {
                            text: "Back"
                            compact: true
                            onClicked: SessionBackend.close()
                        }
                        FlatButton {
                            text: "Logs"
                            compact: true
                            checkable: true
                            checked: root.showSessionLogs
                            onClicked: root.showSessionLogs = checked
                        }
                        FlatButton {
                            text: "copy results"
                            compact: true
                            visible: root.showSessionLogs
                            onClicked: {
                                clipboardHelper.text = SessionBackend.output
                                clipboardHelper.selectAll()
                                clipboardHelper.copy()
                            }
                        }
                        Item { Layout.fillWidth: true }
                        FlatButton {
                            text: "Run again"
                            compact: true
                            enabled: !SessionBackend.running
                            onClicked: {
                                root.showSessionLogs = false
                                SessionBackend.restart()
                            }
                        }
                        FlatButton {
                            text: "Stop"
                            compact: true
                            enabled: SessionBackend.running
                            onClicked: SessionBackend.stop()
                        }
                    }
                }
            }
        }
    }

    // Hidden helper for clipboard copy in QML
    TextEdit {
        id: clipboardHelper
        visible: false
    }

    // ---------------------------------------------------------------------
    // Dialogs
    // ---------------------------------------------------------------------
    Dialog {
        id: settingsDialog
        title: "oboromi / Settings"
        modal: true
        anchors.centerIn: parent
        width: 520
        padding: 16
        background: Rectangle {
            color: "#222324"
            border.color: "#474849"
            border.width: 1
        }
        header: Rectangle {
            height: 36
            color: "#191a1b"
            Label {
                anchors.verticalCenter: parent.verticalCenter
                anchors.left: parent.left
                anchors.leftMargin: 14
                text: settingsDialog.title
                color: "#ebebe8"
                font.weight: Font.Bold
            }
            Rectangle { anchors.left: parent.left; anchors.right: parent.right; anchors.bottom: parent.bottom; height: 1; color: "#393a3b" }
        }

        ColumnLayout {
            anchors.fill: parent
            spacing: 14

            GridLayout {
                Layout.fillWidth: true
                columns: 3
                columnSpacing: 10
                rowSpacing: 12

                Label { text: "Library folder"; color: "#ebebe8" }
                TextField {
                    Layout.fillWidth: true
                    readOnly: true
                    text: LibraryBackend.folder
                    placeholderText: "No folder selected"
                    color: "#ebebe8"
                    placeholderTextColor: "#84888e"
                    leftPadding: 8
                    rightPadding: 8
                    topPadding: 5
                    bottomPadding: 5
                    background: Rectangle {
                        color: "#1b1c1d"
                        border.color: "#474849"
                        border.width: 1
                    }
                }
                FlatButton {
                    text: "Browse..."
                    compact: true
                    onClicked: folderDialog.open()
                }

                Item {}
                CheckBox {
                    id: recursiveCheck
                    Layout.columnSpan: 2
                    text: "Include subfolders"
                    checked: LibraryBackend.recursive
                    onToggled: LibraryBackend.recursive = checked
                    contentItem: Text {
                        text: recursiveCheck.text
                        color: "#ebebe8"
                        font.pixelSize: 14
                        leftPadding: recursiveCheck.indicator.width + 9
                        verticalAlignment: Text.AlignVCenter
                    }
                    indicator: Rectangle {
                        implicitWidth: 16
                        implicitHeight: 16
                        y: parent.height / 2 - height / 2
                        color: recursiveCheck.checked ? "#cacac6" : "transparent"
                        border.width: 2
                        border.color: recursiveCheck.checked ? "#cacac6" : "#767a80"
                    }
                }

                Label { text: "NUP timeout (s)"; color: "#ebebe8" }
                SpinBox {
                    from: 1
                    to: 3600
                    editable: true
                    value: LibraryBackend.timeout
                    onValueModified: LibraryBackend.timeout = value
                }
                Item {}
            }

            RowLayout {
                Layout.fillWidth: true
                Item { Layout.fillWidth: true }
                FlatButton {
                    text: "Close"
                    compact: true
                    accent: true
                    onClicked: settingsDialog.close()
                }
            }
        }
    }

    Dialog {
        id: propertiesDialog
        title: "oboromi / Properties"
        modal: true
        anchors.centerIn: parent
        width: 480
        padding: 18
        background: Rectangle {
            color: "#222324"
            border.color: "#474849"
            border.width: 1
        }
        header: Rectangle {
            height: 36
            color: "#191a1b"
            Label {
                anchors.verticalCenter: parent.verticalCenter
                anchors.left: parent.left
                anchors.leftMargin: 14
                text: propertiesDialog.title
                color: "#ebebe8"
                font.weight: Font.Bold
            }
            Rectangle { anchors.left: parent.left; anchors.right: parent.right; anchors.bottom: parent.bottom; height: 1; color: "#393a3b" }
        }

        ColumnLayout {
            anchors.fill: parent
            spacing: 14

            GridLayout {
                Layout.fillWidth: true
                columns: 2
                columnSpacing: 14
                rowSpacing: 10

                Label { text: "Title"; color: "#b3b4b1" }
                Label { text: root.selectedTitle ? (root.selectedTitle.name || "") : ""; color: "#ebebe8"; wrapMode: Text.WordWrap; Layout.fillWidth: true }

                Label { text: "Format"; color: "#b3b4b1" }
                Label { text: root.selectedTitle ? (root.selectedTitle.format || "") : ""; color: "#ebebe8" }

                Label { text: "Version"; color: "#b3b4b1"; visible: (root.selectedTitle && root.selectedTitle.version) ? true : false }
                Label { text: root.selectedTitle ? (root.selectedTitle.version || "") : ""; color: "#ebebe8"; visible: (root.selectedTitle && root.selectedTitle.version) ? true : false }

                Label { text: "Publisher"; color: "#b3b4b1"; visible: (root.selectedTitle && root.selectedTitle.publisher) ? true : false }
                Label { text: root.selectedTitle ? (root.selectedTitle.publisher || "") : ""; color: "#ebebe8"; visible: (root.selectedTitle && root.selectedTitle.publisher) ? true : false }

                Label { text: "Program ID"; color: "#b3b4b1"; visible: (root.selectedTitle && root.selectedTitle.programId) ? true : false }
                Label { text: root.selectedTitle ? (root.selectedTitle.programId || "") : ""; color: "#ebebe8"; visible: (root.selectedTitle && root.selectedTitle.programId) ? true : false }

                Label { text: "Size"; color: "#b3b4b1"; visible: (root.selectedTitle && root.selectedTitle.sizeText) ? true : false }
                Label { text: root.selectedTitle ? (root.selectedTitle.sizeText || "") : ""; color: "#ebebe8"; visible: (root.selectedTitle && root.selectedTitle.sizeText) ? true : false }

                Label { text: "Path"; color: "#b3b4b1" }
                Label { text: root.selectedTitle ? (root.selectedTitle.path || "") : ""; color: "#ebebe8"; wrapMode: Text.WrapAnywhere; Layout.fillWidth: true }
            }

            RowLayout {
                Layout.fillWidth: true
                Item { Layout.fillWidth: true }
                FlatButton {
                    text: "Close"
                    compact: true
                    onClicked: propertiesDialog.close()
                }
            }
        }
    }

    Dialog {
        id: textureDemoDialog
        title: "oboromi · texture demo"
        modal: true
        anchors.centerIn: parent
        width: 580
        padding: 20
        background: Rectangle {
            color: "#222324"
            border.color: "#474849"
            border.width: 1
        }
        header: Rectangle {
            height: 36
            color: "#191a1b"
            Label {
                anchors.verticalCenter: parent.verticalCenter
                anchors.left: parent.left
                anchors.leftMargin: 14
                text: textureDemoDialog.title
                color: "#ebebe8"
                font.weight: Font.Bold
            }
            Rectangle { anchors.left: parent.left; anchors.right: parent.right; anchors.bottom: parent.bottom; height: 1; color: "#393a3b" }
        }

        ColumnLayout {
            anchors.fill: parent
            spacing: 12

            Label {
                text: "texture transfer"
                color: "#ebebe8"
                font.pixelSize: 22
                font.weight: Font.Bold
            }

            GridLayout {
                columns: 2
                columnSpacing: 20
                rowSpacing: 8

                Label { text: "Source image"; color: "#b3b4b1" }
                Label { text: TextureDemoBackend.resultTitle; color: "#b3b4b1" }

                Rectangle {
                    width: 256
                    height: 192
                    color: "#1b1c1d"
                    border.color: "#474849"
                    Image {
                        anchors.fill: parent
                        source: TextureDemoBackend.sourceUrl
                        smooth: false
                        fillMode: Image.PreserveAspectFit
                    }
                }

                Rectangle {
                    width: 256
                    height: 192
                    color: "#1b1c1d"
                    border.color: "#474849"
                    Label {
                        anchors.centerIn: parent
                        text: "Waiting for upload"
                        color: "#84888e"
                        visible: TextureDemoBackend.resultUrl.length === 0
                    }
                    Image {
                        anchors.fill: parent
                        source: TextureDemoBackend.resultUrl
                        smooth: false
                        fillMode: Image.PreserveAspectFit
                        visible: TextureDemoBackend.resultUrl.length > 0
                    }
                }
            }

            Label {
                Layout.fillWidth: true
                text: TextureDemoBackend.status
                color: "#ebebe8"
                wrapMode: Text.WordWrap
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                FlatButton {
                    text: "Reset"
                    compact: true
                    onClicked: TextureDemoBackend.reset()
                }
                Item { Layout.fillWidth: true }
                FlatButton {
                    text: TextureDemoBackend.stepLabel
                    compact: true
                    accent: true
                    onClicked: TextureDemoBackend.step()
                }
                FlatButton {
                    text: "Close"
                    compact: true
                    onClicked: textureDemoDialog.close()
                }
            }
        }
    }

    Dialog {
        id: aboutDialog
        title: "About oboromi"
        modal: true
        anchors.centerIn: parent
        width: 380
        padding: 18
        background: Rectangle {
            color: "#222324"
            border.color: "#474849"
            border.width: 1
        }
        ColumnLayout {
            anchors.fill: parent
            spacing: 14
            Label {
                text: "Experimental Switch 2 emulator.\nGame rendering is in development."
                color: "#ebebe8"
                wrapMode: Text.WordWrap
            }
            RowLayout {
                Layout.fillWidth: true
                Item { Layout.fillWidth: true }
                FlatButton {
                    text: "OK"
                    compact: true
                    accent: true
                    onClicked: aboutDialog.close()
                }
            }
        }
    }

    Dialog {
        id: errorDialog
        title: "Cannot open title"
        modal: true
        anchors.centerIn: parent
        width: 420
        padding: 18
        onClosed: LibraryBackend.clearError()
        background: Rectangle {
            color: "#222324"
            border.color: "#474849"
            border.width: 1
        }
        ColumnLayout {
            anchors.fill: parent
            spacing: 14
            Label {
                Layout.fillWidth: true
                text: LibraryBackend.errorMessage
                color: "#ff8b79"
                wrapMode: Text.WordWrap
            }
            RowLayout {
                Layout.fillWidth: true
                Item { Layout.fillWidth: true }
                FlatButton {
                    text: "OK"
                    compact: true
                    onClicked: errorDialog.close()
                }
            }
        }
    }
}
