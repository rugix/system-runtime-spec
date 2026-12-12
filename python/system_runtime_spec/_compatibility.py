from collections.abc import Sequence

from ._version import Comparator, Version, matches_requirement, parse_requirement
from .models.common import Diagnostic
from .models.component import (
    CapabilityDeclaration,
    CapabilitySelectorDeclaration,
    CompatibilityProblem,
    CompatibilityProblem_Conflict,
    CompatibilityProblem_DuplicateClaim,
    CompatibilityProblem_DuplicateComponent,
    CompatibilityProblem_UnsatisfiedRequirement,
    CompatibilityReport,
    ComponentDeclaration,
)


def check(
    declarations: Sequence[ComponentDeclaration], diagnostics: Sequence[Diagnostic]
) -> CompatibilityReport:
    provided: list[tuple[str, int, CapabilityDeclaration, Version | None]] = []
    selectors: list[
        tuple[str, int, bool, CapabilitySelectorDeclaration, list[Comparator] | None]
    ] = []
    ids: dict[str, list[int]] = {}
    claims: dict[str, tuple[list[str], list[int]]] = {}
    for position, component in enumerate(declarations):
        ids.setdefault(component.id, []).append(position)
        implicit = CapabilityDeclaration(id=component.id, version=component.version)
        for capability in [implicit, *(component.provides or [])]:
            version = capability.version
            provided.append(
                (
                    component.id,
                    position,
                    capability,
                    Version.parse(version) if version is not None else None,
                )
            )
        for claim in dict.fromkeys(claim.id for claim in component.claims or []):
            owners, positions = claims.setdefault(claim, ([], []))
            owners.append(component.id)
            positions.append(position)
        for conflict, entries in (
            (False, component.requires),
            (True, component.conflicts),
        ):
            for selector in entries or []:
                text = selector.version
                selectors.append(
                    (
                        component.id,
                        position,
                        conflict,
                        selector,
                        parse_requirement(text) if text is not None else None,
                    )
                )
    problems: list[CompatibilityProblem] = [
        CompatibilityProblem_DuplicateComponent(id=id, declarations=positions)
        for id, positions in sorted(ids.items(), key=lambda item: item[0].encode())
        if len(positions) > 1
    ]
    problems.extend(
        CompatibilityProblem_DuplicateClaim(
            id=id, components=owners, declarations=positions
        )
        for id, (owners, positions) in sorted(
            claims.items(), key=lambda item: item[0].encode()
        )
        if len(owners) > 1
    )
    for component_id, position, conflict, selector, requirement in selectors:
        matches = [
            (provider, provider_position, capability)
            for provider, provider_position, capability, version in provided
            if capability.id == selector.id
            and (selector.value is None or selector.value == capability.value)
            and (
                requirement is None
                or (version is not None and matches_requirement(requirement, version))
            )
        ]
        if conflict:
            problems.extend(
                CompatibilityProblem_Conflict(
                    component=component_id,
                    declaration=position,
                    selector=selector,
                    provider=provider,
                    provider_declaration=provider_position,
                    capability=capability,
                )
                for provider, provider_position, capability in matches
            )
        elif not matches:
            problems.append(
                CompatibilityProblem_UnsatisfiedRequirement(
                    component=component_id, declaration=position, selector=selector
                )
            )
    return CompatibilityReport(
        consistent=not problems
        and all(item.severity != "Error" for item in diagnostics),
        problems=problems,
        diagnostics=list(diagnostics),
    )
