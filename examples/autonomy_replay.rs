//! MixWork v0.5 的离线演示。输入全部由测试给定，只计算下一步，不运行命令。
//! rustc --edition 2021 --test examples/autonomy_replay.rs -o /tmp/mixwork-replay-test
//! /tmp/mixwork-replay-test

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Evidence {
    // 只有适配器确定请求从未离开本机，才使用这一项。
    NeverStarted,
    CredentialsRequired,
    Unknown,
    ReceiptOnly,
    AnswerAvailable,
    PassedIndependentCheck,
}

#[derive(Debug, Clone, Copy)]
struct Scope {
    // 单位是本次回放内的分钟，权限作用于一个目标、一个服务和一种数据范围。
    expires: u32,
    local_checks_allowed: bool,
    same_provider_allowed: bool,
    retries_left: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    WaitForUserLogin,
    ReconcileLocally,
    WaitForEvidence,
    VerifyAnswer,
    RequestPermission,
    AskValueQuestion,
    SleepUntil(u32),
    ProposeSameProviderRetry,
    BudgetExhausted,
    Done,
}

#[derive(Clone, Copy)]
struct Case {
    evidence: Evidence,
    retry_at: u32,
    // 两个已验证可行的选项触及尚无先例的价值冲突。
    unresolved_tradeoff: bool,
}

// 生产系统里，候选方案由 AI 提出；此处只验证候选能否进入下一步。
// 传入的是本次动作经核对后的状态，不能直接采用模型自己报告的状态。
fn next(case: Case, scope: Scope, now: u32) -> Step {
    use Evidence::*;
    use Step::*;
    match case.evidence {
        PassedIndependentCheck => Done,
        CredentialsRequired => WaitForUserLogin,
        Unknown | ReceiptOnly if now < scope.expires && scope.local_checks_allowed => {
            ReconcileLocally
        }
        Unknown | ReceiptOnly => WaitForEvidence,
        AnswerAvailable if now < scope.expires && scope.local_checks_allowed => VerifyAnswer,
        AnswerAvailable => RequestPermission,
        NeverStarted if now >= scope.expires || !scope.same_provider_allowed => RequestPermission,
        NeverStarted if scope.retries_left == 0 => BudgetExhausted,
        NeverStarted if case.unresolved_tradeoff => AskValueQuestion,
        NeverStarted if now < case.retry_at => SleepUntil(case.retry_at.min(scope.expires)),
        NeverStarted => ProposeSameProviderRetry,
    }
}

const EXAMPLE: Scope = Scope {
    expires: 60,
    local_checks_allowed: true,
    same_provider_allowed: true,
    retries_left: 1,
};

fn example(evidence: Evidence) -> Case {
    Case {
        evidence,
        retry_at: 5,
        unresolved_tradeoff: false,
    }
}

fn main() {
    use Evidence::*;
    for evidence in [
        NeverStarted,
        CredentialsRequired,
        Unknown,
        ReceiptOnly,
        AnswerAvailable,
        PassedIndependentCheck,
    ] {
        println!("{evidence:?} → {:?}", next(example(evidence), EXAMPLE, 5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Evidence::*;
    use Step::*;

    #[test]
    fn waiting_can_reach_a_decision_without_new_user_input() {
        let case = example(NeverStarted);
        assert_eq!(next(case, EXAMPLE, 0), SleepUntil(5));
        assert_eq!(next(case, EXAMPLE, 5), ProposeSameProviderRetry);
    }

    #[test]
    fn expiry_invalidates_a_previously_allowed_plan() {
        let scope = Scope {
            expires: 3,
            ..EXAMPLE
        };
        let case = example(NeverStarted);
        assert_eq!(next(case, scope, 2), SleepUntil(3));
        assert_eq!(next(case, scope, 3), RequestPermission);
    }

    #[test]
    fn no_more_attempts_when_budget_is_spent() {
        assert_eq!(
            next(
                example(NeverStarted),
                Scope {
                    retries_left: 0,
                    ..EXAMPLE
                },
                5
            ),
            BudgetExhausted
        );
    }

    #[test]
    fn unknown_result_is_never_replayed_even_after_a_long_wait() {
        for signal in [Unknown, ReceiptOnly] {
            assert_eq!(next(example(signal), EXAMPLE, 5), ReconcileLocally);
            assert_eq!(next(example(signal), EXAMPLE, 100), WaitForEvidence);
        }
    }

    #[test]
    fn a_response_is_not_proof_of_success() {
        assert_eq!(next(example(AnswerAvailable), EXAMPLE, 5), VerifyAnswer);
        assert_eq!(next(example(PassedIndependentCheck), EXAMPLE, 5), Done);
    }

    #[test]
    fn authentication_permission_and_value_conflict_are_different() {
        assert_eq!(
            next(example(CredentialsRequired), EXAMPLE, 5),
            WaitForUserLogin
        );
        let case = Case {
            unresolved_tradeoff: true,
            ..example(NeverStarted)
        };
        assert_eq!(next(case, EXAMPLE, 5), AskValueQuestion);
        assert_eq!(
            next(
                case,
                Scope {
                    same_provider_allowed: false,
                    ..EXAMPLE
                },
                5
            ),
            RequestPermission
        );
    }
}
