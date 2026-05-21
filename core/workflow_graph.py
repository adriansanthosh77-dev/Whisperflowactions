"""
workflow_graph.py — DAG-based multi-step execution.

Replaces the linear step iteration with a graph that supports
dependency ordering, parallel groups, and conditional failure handling.
"""
import logging
from dataclasses import dataclass, field
from typing import Optional
from models.intent_schema import IntentResult

logger = logging.getLogger(__name__)


@dataclass
class WorkflowNode:
    step_id: str
    intent: IntentResult
    depends_on: list[str] = field(default_factory=list)
    on_failure: str = "abort"
    parallel_group: str = ""
    status: str = "pending"  # pending | running | success | failed | skipped


class WorkflowGraph:
    def __init__(self):
        self.nodes: dict[str, WorkflowNode] = {}

    def add_node(self, node: WorkflowNode):
        self.nodes[node.step_id] = node

    def add_edge(self, from_id: str, to_id: str):
        node = self.nodes.get(to_id)
        if node and from_id not in node.depends_on:
            node.depends_on.append(from_id)

    def get_node(self, step_id: str) -> Optional[WorkflowNode]:
        return self.nodes.get(step_id)

    def has_pending_nodes(self) -> bool:
        return any(n.status == "pending" for n in self.nodes.values())

    def all_terminal(self) -> bool:
        return all(n.status in ("success", "failed", "skipped") for n in self.nodes.values())

    def get_ready_nodes(self) -> list[WorkflowNode]:
        ready = []
        for node in self.nodes.values():
            if node.status != "pending":
                continue
            deps_met = all(
                self.nodes.get(d) and self.nodes[d].status in ("success", "skipped")
                for d in node.depends_on
            )
            if deps_met:
                ready.append(node)
        return ready

    def mark_completed(self, step_id: str, success: bool):
        node = self.nodes.get(step_id)
        if not node:
            return
        if success:
            node.status = "success"
        elif node.on_failure == "skip":
            node.status = "skipped"
            logger.info(f"Step {step_id} failed → skipped (on_failure=skip)")
        else:
            node.status = "failed"

    def mark_aborted(self):
        for node in self.nodes.values():
            if node.status == "pending":
                node.status = "skipped"

    def get_failed(self) -> list[WorkflowNode]:
        return [n for n in self.nodes.values() if n.status == "failed"]

    def to_dict(self, include_results: bool = True) -> dict:
        data = {"nodes": {}}
        for sid, node in self.nodes.items():
            data["nodes"][sid] = {
                "step_id": sid,
                "depends_on": list(node.depends_on),
                "on_failure": node.on_failure,
                "parallel_group": node.parallel_group,
                "status": node.status,
            }
        return data

    @classmethod
    def from_steps(cls, steps: list[IntentResult]) -> "WorkflowGraph":
        graph = cls()
        for i, step in enumerate(steps):
            sid = step.step_id or f"step_{i}"
            graph.add_node(WorkflowNode(
                step_id=sid,
                intent=step,
                depends_on=list(step.depends_on),
                on_failure=step.on_failure,
                parallel_group=step.parallel_group,
                status="pending",
            ))
        return graph
