module full_adder_tb;
    reg a, b, cin;
    wire sum, cout;

    full_adder uut(.a(a), .b(b), .cin(cin), .sum(sum), .cout(cout));

    integer errors = 0;
    integer i;

    task check;
        input expected_sum, expected_cout;
        begin
            #1;
            if (sum !== expected_sum || cout !== expected_cout) begin
                $display("FAIL: a=%b b=%b cin=%b -> sum=%b cout=%b (expected sum=%b cout=%b)",
                    a, b, cin, sum, cout, expected_sum, expected_cout);
                errors = errors + 1;
            end else begin
                $display("PASS: a=%b b=%b cin=%b -> sum=%b cout=%b",
                    a, b, cin, sum, cout);
            end
        end
    endtask

    initial begin
        $display("=== Pre-synth simulation ===");
        a=0; b=0; cin=0; #1; check(0, 0);
        a=0; b=0; cin=1; #1; check(1, 0);
        a=0; b=1; cin=0; #1; check(1, 0);
        a=0; b=1; cin=1; #1; check(0, 1);
        a=1; b=0; cin=0; #1; check(1, 0);
        a=1; b=0; cin=1; #1; check(0, 1);
        a=1; b=1; cin=0; #1; check(0, 1);
        a=1; b=1; cin=1; #1; check(1, 1);
        #1;
        if (errors == 0)
            $display("ALL PASSED");
        else
            $display("%0d ERRORS", errors);
        $finish;
    end
endmodule
