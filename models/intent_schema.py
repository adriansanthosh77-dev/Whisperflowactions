"""
intent_schema.py — Standard Python dataclasses for intent and context.
Removed Pydantic to ensure compatibility with Python 3.14.
"""
from typing import Optional, Any, Literal
from dataclasses import dataclass, field
from enum import StrEnum


class IntentType(StrEnum):
    BROWSER_ACTION = "browser_action"
    CHAT = "chat"
    CHAT_REFLEX = "chat_reflex"
    CREATE_TASK = "create_task"
    DESCRIBE_SCREEN = "describe_screen"
    DICTATION_MODE = "dictation_mode"
    OPEN_APP = "open_app"
    PC_ACTION = "pc_action"
    REMINDER = "reminder"
    REPLY_PROFESSIONALLY = "reply_professionally"
    SEND_MESSAGE = "send_message"
    SUMMARIZE = "summarize"
    TAUGHT_WORKFLOW = "taught_workflow"
    UNKNOWN = "unknown"


_REQUIRED_PARAMS: dict[IntentType, set[str]] = {
    IntentType.BROWSER_ACTION: set(),
    IntentType.CHAT: {"topic"},
    IntentType.CHAT_REFLEX: {"mode"},
    IntentType.CREATE_TASK: {"text"},
    IntentType.DESCRIBE_SCREEN: set(),
    IntentType.DICTATION_MODE: {"operation"},
    IntentType.OPEN_APP: set(),
    IntentType.PC_ACTION: set(),
    IntentType.REMINDER: {"text", "delay_seconds"},
    IntentType.SEND_MESSAGE: {"message"},
    IntentType.SUMMARIZE: set(),
    IntentType.TAUGHT_WORKFLOW: {"steps"},
    IntentType.UNKNOWN: set(),
}


@dataclass
class IntentResult:
    intent: IntentType
    app: str = "browser"
    target: str = ""
    data: dict[str, Any] = field(default_factory=dict)
    confidence: float = 1.0
    raw_text: str = ""
    query: str = ""
    requires_verification: bool = True
    max_retries: int = 0
    step_id: str = ""
    depends_on: list[str] = field(default_factory=list)
    on_failure: str = "abort"
    parallel_group: str = ""
    # Structured fields (backward-compatible)
    action: str = ""
    complexity: str = "simple"
    requires_llm: bool = False

    def validate(self) -> list[str]:
        missing: list[str] = []
        for key in _REQUIRED_PARAMS.get(self.intent, set()):
            if key in ("topic", "mode", "operation", "steps"):
                if key not in self.data:
                    missing.append(key)
            elif key == "text":
                if not self.data.get("text"):
                    missing.append(key)
            elif key == "delay_seconds":
                if "delay_seconds" not in self.data:
                    missing.append(key)
            elif key == "message":
                if not self.data.get("message"):
                    missing.append(key)
        return missing


SafetyLevel = Literal["safe", "confirm", "blocked", "forbidden"]


@dataclass
class ActionRequest:
    action_type: str           # browser | pc | message | file | system
    operation: str             # open | search | click | type | launch_app | etc.
    target: str = ""
    text: str = ""
    app: str = ""
    url: str = ""
    safety_level: SafetyLevel = "safe"
    requires_confirmation: bool = False
    data: dict[str, Any] = field(default_factory=dict)


@dataclass
class ExecutionResult:
    success: bool
    message: str = ""
    needs_user: bool = False
    blocked_reason: str = ""
    observed_state: dict[str, Any] = field(default_factory=dict)

    def as_tuple(self) -> tuple[bool, str]:
        if self.needs_user and self.blocked_reason:
            return False, self.blocked_reason
        return self.success, self.message


@dataclass
class Context:
    active_app: str = ""
    url: str = ""
    selected_text: str = ""
    clipboard: str = ""
    dom: dict[str, Any] = field(default_factory=dict)
    mouse: dict[str, Any] = field(default_factory=dict)
    learning_hints: list[str] = field(default_factory=list)
    history: list[dict[str, Any]] = field(default_factory=list) # [{command, success, result}]
